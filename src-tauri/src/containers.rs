//! Docker and Podman container support (docs/design/containers.md section 3.10): parsing each
//! engine's CLI output into the shared `Container` shape, engine detection, the `containers_*`
//! commands, starting and stopping the engines themselves, and the per-engine `events`
//! watcher that emits `containers://changed`.
//!
//! The CLIs' `--format json` output is not a stable contract (section 12), so every field is
//! optional: an element that is not an object is skipped, and a missing field takes an empty
//! or `unknown` value, so a format change degrades a row rather than the list.
//!
//! Every CLI runs with an argument list, never through a shell, and ids follow `--` (section 9).

use std::{
    collections::{HashMap, HashSet},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{
    AppHandle, Emitter, Manager, State,
    ipc::{Channel, InvokeResponseBody},
};

use crate::lock::LockExt;
use crate::child_process::prepare;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Engine {
    Docker,
    Podman,
}

impl Engine {
    /// The CLI program name.
    pub fn cli(self) -> &'static str {
        match self {
            Engine::Docker => "docker",
            Engine::Podman => "podman",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContainerState {
    Running,
    Paused,
    Exited,
    Created,
    Restarting,
    Dead,
    Unknown,
}

impl ContainerState {
    fn parse(text: &str) -> Self {
        match text.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "paused" => Self::Paused,
            // Podman reports a stopped container as "stopped" as well as "exited".
            "exited" | "stopped" => Self::Exited,
            "created" => Self::Created,
            "restarting" => Self::Restarting,
            "dead" => Self::Dead,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Port {
    pub host: u16,
    pub container: u16,
    pub protocol: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Container {
    pub engine: Engine,
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: ContainerState,
    pub status_text: String,
    pub ports: Vec<Port>,
    pub project: Option<String>,
    pub service: Option<String>,
    /// The compose project's folder on the host, from compose's `working_dir` label.
    pub working_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineState {
    pub engine: Engine,
    pub running: bool,
    /// A start or stop this app has in flight.
    pub pending: Option<Lifecycle>,
    /// Whether `containers_engine_start` knows how to start this engine.
    pub can_start: bool,
    /// Whether `containers_engine_stop` knows how to stop this engine.
    pub can_stop: bool,
    /// A command the user can run themselves to start this engine when the app has no control
    /// of its own (a system `docker.service` needs root). Shown, never run.
    pub start_command: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Lifecycle {
    Starting,
    Stopping,
}

/// How this machine starts and stops an engine. Docker Engine inside WSL and Rancher Desktop
/// match none of these, so they get no controls rather than a button that cannot work.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Control {
    None,
    /// Docker Desktop 4.37 and later: `docker desktop start` and `docker desktop stop`.
    DockerDesktopCli,
    /// An older Docker Desktop: launching its executable starts it, and nothing stops it
    /// cleanly short of its own Quit, so it has no stop.
    DockerDesktopExe(PathBuf),
    /// `podman machine start` and `podman machine stop` on this machine.
    PodmanMachine(String),
    /// `systemctl --user start` and `stop` on a user unit: Docker Desktop for Linux, or rootless
    /// Docker Engine.
    SystemdUser(String),
}

impl Control {
    fn can_start(&self) -> bool {
        *self != Control::None
    }

    fn can_stop(&self) -> bool {
        matches!(
            self,
            Control::DockerDesktopCli | Control::PodmanMachine(_) | Control::SystemdUser(_)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainersSnapshot {
    pub engines: Vec<EngineState>,
    pub containers: Vec<Container>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerStats {
    pub engine: Engine,
    pub id: String,
    pub cpu_percent: Option<f64>,
    pub mem_usage: Option<String>,
    pub mem_percent: Option<f64>,
}

/// The string at the first of `keys` that holds one, else empty.
fn text(obj: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        .unwrap_or("")
        .to_string()
}

fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|v| !v.is_empty())
}

/// Compose project, service, and working folder from a label lookup, docker-compose labels first.
fn compose(
    get: impl Fn(&str) -> Option<String>,
) -> (Option<String>, Option<String>, Option<String>) {
    let project = non_empty(get("com.docker.compose.project"))
        .or_else(|| non_empty(get("io.podman.compose.project")));
    let service = non_empty(get("com.docker.compose.service"))
        .or_else(|| non_empty(get("io.podman.compose.service")));
    let working_dir = non_empty(get("com.docker.compose.project.working_dir"));
    (project, service, working_dir)
}

/// Docker's `Labels` is one string, `k=v,k=v`. A value can itself hold commas, so a segment
/// with no `=` is ignored rather than treated as a new label.
fn docker_labels(text: &str) -> Vec<(String, String)> {
    text.split(',')
        .filter_map(|seg| {
            seg.split_once('=')
                .map(|(k, v)| (k.trim().to_string(), v.to_string()))
        })
        .collect()
}

fn push_unique(ports: &mut Vec<Port>, port: Port) {
    if !ports.contains(&port) {
        ports.push(port);
    }
}

fn parse_range(s: &str) -> Option<(u16, u16)> {
    match s.split_once('-') {
        Some((a, b)) => Some((a.trim().parse().ok()?, b.trim().parse().ok()?)),
        None => {
            let n = s.trim().parse().ok()?;
            Some((n, n))
        }
    }
}

/// Docker's `Ports` text, e.g. `0.0.0.0:8080->80/tcp, [::]:8080->80/tcp, 6379/tcp`. Entries
/// with no host side are dropped; the IPv4 and IPv6 forms of one mapping collapse into one.
/// A host range maps to the container range pairwise when both have the same length.
fn docker_ports(text: &str) -> Vec<Port> {
    let mut ports = Vec::new();
    for entry in text.split(',') {
        let entry = entry.trim();
        let Some((host_part, rest)) = entry.split_once("->") else {
            continue;
        };
        // The host port follows the last colon; the address before it may be IPv6.
        let host_ports = host_part.rsplit_once(':').map_or(host_part, |(_, p)| p);
        let (container_ports, protocol) = rest.split_once('/').unwrap_or((rest, "tcp"));
        let (Some((h0, h1)), Some((c0, c1))) =
            (parse_range(host_ports), parse_range(container_ports))
        else {
            continue;
        };
        if h1 < h0 || c1 < c0 || h1 - h0 != c1 - c0 {
            continue;
        }
        for i in 0..=(h1 - h0) {
            push_unique(
                &mut ports,
                Port {
                    host: h0 + i,
                    container: c0 + i,
                    protocol: protocol.trim().to_string(),
                },
            );
        }
    }
    ports
}

fn json_lines(text: &str) -> impl Iterator<Item = Value> + '_ {
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .filter(Value::is_object)
}

fn json_array_objects(text: &str) -> Vec<Value> {
    match serde_json::from_str::<Value>(text.trim()) {
        Ok(Value::Array(items)) => items.into_iter().filter(Value::is_object).collect(),
        _ => Vec::new(),
    }
}

/// Parses `docker ps -a --format json`: one JSON object per line.
pub fn parse_docker_ps(text: &str) -> Vec<Container> {
    json_lines(text)
        .map(|v| {
            let labels = docker_labels(&self::text(&v, &["Labels"]));
            let (project, service, working_dir) = compose(|k| {
                labels
                    .iter()
                    .find(|(lk, _)| lk == k)
                    .map(|(_, lv)| lv.clone())
            });
            // `Names` can list several comma-separated names when linked; the first is the
            // container's own.
            let names = self::text(&v, &["Names"]);
            let name = names.split(',').next().unwrap_or("").to_string();
            Container {
                engine: Engine::Docker,
                id: self::text(&v, &["ID"]),
                name,
                image: self::text(&v, &["Image"]),
                state: ContainerState::parse(&self::text(&v, &["State"])),
                status_text: self::text(&v, &["Status"]),
                ports: docker_ports(&self::text(&v, &["Ports"])),
                project,
                service,
                working_dir,
            }
        })
        .collect()
}

fn as_u16(v: Option<&Value>) -> Option<u16> {
    match v? {
        Value::Number(n) => n.as_u64().and_then(|n| u16::try_from(n).ok()),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn podman_ports(list: Option<&Value>) -> Vec<Port> {
    let mut ports = Vec::new();
    let Some(Value::Array(list)) = list else {
        return ports;
    };
    for p in list.iter().filter(|p| p.is_object()) {
        let (Some(host), Some(container)) =
            (as_u16(p.get("host_port")), as_u16(p.get("container_port")))
        else {
            continue;
        };
        if host == 0 {
            continue;
        }
        let protocol = match text(p, &["protocol"]) {
            s if s.is_empty() => "tcp".to_string(),
            s => s,
        };
        // `range` is the number of consecutive ports the mapping covers (1 when absent);
        // each is expanded so every published port gets its own link.
        let count = as_u16(p.get("range")).unwrap_or(1).max(1);
        for i in 0..count {
            let (Some(h), Some(c)) = (host.checked_add(i), container.checked_add(i)) else {
                break;
            };
            push_unique(
                &mut ports,
                Port {
                    host: h,
                    container: c,
                    protocol: protocol.clone(),
                },
            );
        }
    }
    ports
}

/// Parses `podman ps -a --format json`: one JSON array.
pub fn parse_podman_ps(text: &str) -> Vec<Container> {
    json_array_objects(text)
        .iter()
        .map(|v| {
            let name = match v.get("Names") {
                Some(Value::Array(names)) => names
                    .iter()
                    .find_map(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                Some(Value::String(s)) => s.clone(),
                _ => String::new(),
            };
            let labels = v.get("Labels").and_then(Value::as_object);
            let (project, service, working_dir) = compose(|k| {
                labels
                    .and_then(|l| l.get(k))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
            Container {
                engine: Engine::Podman,
                id: self::text(v, &["Id"]),
                name,
                image: self::text(v, &["Image"]),
                state: ContainerState::parse(&self::text(v, &["State"])),
                status_text: self::text(v, &["Status"]),
                ports: podman_ports(v.get("Ports")),
                project,
                service,
                working_dir,
            }
        })
        .collect()
}

/// A percentage given as `"1.23%"` text or a bare number.
fn percent(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().trim_end_matches('%').trim().parse().ok(),
        _ => None,
    }
}

struct StatsKeys {
    id: &'static [&'static str],
    cpu: &'static [&'static str],
    mem: &'static [&'static str],
    pct: &'static [&'static str],
}

fn stats_from(engine: Engine, v: &Value, keys: &StatsKeys) -> ContainerStats {
    let first = |ks: &[&str]| ks.iter().find_map(|k| v.get(*k));
    ContainerStats {
        engine,
        id: text(v, keys.id),
        cpu_percent: percent(first(keys.cpu)),
        mem_usage: Some(text(v, keys.mem)).filter(|s| !s.is_empty()),
        mem_percent: percent(first(keys.pct)),
    }
}

const DOCKER_STATS_KEYS: StatsKeys = StatsKeys {
    id: &["ID"],
    cpu: &["CPUPerc"],
    mem: &["MemUsage"],
    pct: &["MemPerc"],
};

const PODMAN_STATS_KEYS: StatsKeys = StatsKeys {
    id: &["id", "ID"],
    cpu: &["cpu_percent", "CPU", "cpu"],
    mem: &["mem_usage", "MemUsage"],
    pct: &["mem_percent", "MemPerc"],
};

/// Parses `docker stats --no-stream --format json`: one JSON object per line.
pub fn parse_docker_stats(text: &str) -> Vec<ContainerStats> {
    json_lines(text)
        .map(|v| stats_from(Engine::Docker, &v, &DOCKER_STATS_KEYS))
        .collect()
}

/// Parses `podman stats --no-stream --format json`: one JSON array.
pub fn parse_podman_stats(text: &str) -> Vec<ContainerStats> {
    json_array_objects(text)
        .iter()
        .map(|v| stats_from(Engine::Podman, v, &PODMAN_STATS_KEYS))
        .collect()
}

const ENGINES: [Engine; 2] = [Engine::Docker, Engine::Podman];
const CHANGE_DEBOUNCE: Duration = Duration::from_millis(300);
/// How often an engine that is not running is re-probed while the front end watches containers.
const RETRY_INTERVAL: Duration = Duration::from_secs(10);
/// The longest wait between probes of a stopped engine while nothing watches; the wait doubles
/// from RETRY_INTERVAL up to this.
const IDLE_RETRY_MAX: Duration = Duration::from_secs(300);
/// How often a watched, stopped engine rechecks how it can be started.
const CONTROL_RECHECK: Duration = Duration::from_secs(60);
/// Delay before re-listing after a `ps` failure on an engine believed to be running.
const SNAPSHOT_RETRY: Duration = Duration::from_secs(3);
/// A CLI whose daemon is starting or wedged can hang on `version`; detection must not stall.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
/// Docker Desktop and a Podman machine take tens of seconds to boot a VM; a cold start on a
/// slow disk can take a few minutes.
const LIFECYCLE_TIMEOUT: Duration = Duration::from_secs(240);
/// How often a start or stop re-probes the engine while waiting for it to change state.
const LIFECYCLE_POLL: Duration = Duration::from_secs(2);
/// How long a command waits for startup detection before answering with what it has.
const DETECTION_WAIT: Duration = Duration::from_secs(20);

impl Engine {
    fn label(self) -> &'static str {
        match self {
            Engine::Docker => "Docker",
            Engine::Podman => "Podman",
        }
    }

    fn exe_name(self) -> String {
        if cfg!(windows) {
            format!("{}.exe", self.cli())
        } else {
            self.cli().to_string()
        }
    }
}

fn find_in(path_var: &std::ffi::OsStr, exe: &str) -> Option<PathBuf> {
    std::env::split_paths(path_var)
        .map(|d| d.join(exe))
        .find(|p| p.is_file())
}

fn locate(engine: Engine) -> Option<PathBuf> {
    find_in(&std::env::var_os("PATH")?, &engine.exe_name())
}

fn command(cli: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(cli);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    prepare(&mut cmd);
    cmd
}

fn exec(cli: &Path, args: &[&str]) -> Result<String, String> {
    let out = command(cli, args)
        .output()
        .map_err(|e| format!("{}: {e}", cli.display()))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(if err.is_empty() {
        format!("{} exited with {}", cli.display(), out.status)
    } else {
        err
    })
}

/// Docker exits non-zero and prints a null `Server` when its daemon is down; Podman exits
/// non-zero when its machine is stopped. Unparseable output from a successful run counts as
/// running, so a format change does not hide a working engine.
fn version_says_running(success: bool, stdout: &str) -> bool {
    success
        && match serde_json::from_str::<Value>(stdout.trim()) {
            Ok(v) => !v.get("Server").is_some_and(Value::is_null),
            Err(_) => true,
        }
}

/// Runs `cmd` and returns whether it succeeded plus its stdout, or None when it cannot start or
/// outlasts `timeout` (it is killed then). Stderr is discarded.
fn capture(mut cmd: Command, timeout: Duration) -> Option<(bool, String)> {
    cmd.stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut out) = stdout {
            let _ = out.read_to_end(&mut bytes);
        }
        let _ = tx.send(bytes);
    });
    let Ok(bytes) = rx.recv_timeout(timeout) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let success = child.wait().is_ok_and(|s| s.success());
    Some((success, String::from_utf8_lossy(&bytes).into_owned()))
}

/// Whether the engine behind `cli` answers `version`.
fn probe(cli: &Path) -> bool {
    capture(command(cli, &["version", "--format", "json"]), PROBE_TIMEOUT)
        .is_some_and(|(success, out)| version_says_running(success, &out))
}

/// The machine `podman machine start` should act on: the default one, else the first. Podman
/// can mark none as default even when only one machine exists.
fn podman_machine(list_json: &str) -> Option<String> {
    let machines = json_array_objects(list_json);
    let name = |v: &Value| non_empty(v.get("Name").and_then(Value::as_str).map(str::to_string));
    machines
        .iter()
        .find(|v| v.get("Default").and_then(Value::as_bool) == Some(true))
        .and_then(name)
        .or_else(|| machines.iter().find_map(name))
}

/// `Docker Desktop.exe` in the install whose CLI is `<install>\resources\bin\docker.exe`.
fn docker_desktop_exe_for(cli: &Path) -> Option<PathBuf> {
    let install = cli.parent()?.parent()?.parent()?;
    Some(install.join("Docker Desktop.exe"))
}

/// Whether `docker desktop` exists, from `docker desktop --help`.
fn has_docker_desktop_cli(cli: &Path) -> bool {
    capture(command(cli, &["desktop", "--help"]), PROBE_TIMEOUT)
        .is_some_and(|(success, out)| success && is_desktop_help(&out))
}

/// Whether `docker desktop --help` printed the Desktop plugin's own help. Without the plugin,
/// docker 29 prints its general help for the unknown command and exits 0, and that help lists
/// `start` too, so only the usage line tells them apart.
fn is_desktop_help(out: &str) -> bool {
    out.lines()
        .find_map(|line| line.trim_start().strip_prefix("Usage:"))
        .is_some_and(|usage| usage.trim_start().starts_with("docker desktop"))
}

/// Docker's user units in the order they are preferred: Docker Desktop for Linux, then rootless
/// Docker Engine.
const DOCKER_USER_UNITS: [&str; 2] = ["docker-desktop.service", "docker.service"];
const DOCKER_SYSTEM_UNIT: &str = "docker.service";
/// What the user runs themselves when only the system unit exists, since starting it needs root.
const SYSTEM_START_COMMAND: &str = "sudo systemctl start docker";
/// `systemctl` answers from local files, so a probe that takes longer than this is wedged.
const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(5);

/// How a Linux machine starts Docker, from what the probes found: the `docker desktop` command,
/// the user units that exist (any order), and whether the system `docker.service` exists. With
/// no control but a system unit, the second value is the command for the user to run.
fn linux_control(
    desktop_cli: bool,
    user_units: &[&str],
    system_docker_unit: bool,
) -> (Control, Option<String>) {
    if desktop_cli {
        return (Control::DockerDesktopCli, None);
    }
    if let Some(unit) = DOCKER_USER_UNITS.iter().find(|u| user_units.contains(u)) {
        return (Control::SystemdUser((*unit).to_string()), None);
    }
    let command = system_docker_unit.then(|| SYSTEM_START_COMMAND.to_string());
    (Control::None, command)
}

/// Whether `systemctl list-unit-files --no-legend` output lists `unit`. Each line starts with
/// the unit name; the command exits 0 with no output when nothing matches.
fn unit_listed(output: &str, unit: &str) -> bool {
    output
        .lines()
        .any(|line| line.split_whitespace().next() == Some(unit))
}

/// Whether `unit` exists, for the user manager or (`user` false) the system one. Any failure,
/// such as no user bus (WSL), a missing binary, or a timeout, counts as absent.
fn systemd_unit_exists(systemctl: &Path, user: bool, unit: &str) -> bool {
    let mut args = vec!["list-unit-files", "--no-legend", unit];
    if user {
        args.insert(0, "--user");
    }
    capture(command(systemctl, &args), SYSTEMCTL_TIMEOUT)
        .is_some_and(|(success, out)| success && unit_listed(&out, unit))
}

fn detect_linux_docker(cli: &Path, systemctl: Option<&Path>) -> (Control, Option<String>) {
    if has_docker_desktop_cli(cli) {
        return linux_control(true, &[], false);
    }
    let Some(systemctl) = systemctl else {
        return linux_control(false, &[], false);
    };
    let user_units: Vec<&str> = DOCKER_USER_UNITS
        .iter()
        .copied()
        .filter(|u| systemd_unit_exists(systemctl, true, u))
        .collect();
    // Only a machine with no control of its own needs the system unit's command.
    let system = user_units.is_empty() && systemd_unit_exists(systemctl, false, DOCKER_SYSTEM_UNIT);
    linux_control(false, &user_units, system)
}

fn detect_control(engine: Engine, cli: &Path) -> (Control, Option<String>) {
    match engine {
        Engine::Docker if cfg!(target_os = "linux") => {
            let systemctl = std::env::var_os("PATH").and_then(|p| find_in(&p, "systemctl"));
            detect_linux_docker(cli, systemctl.as_deref())
        }
        Engine::Docker => {
            if has_docker_desktop_cli(cli) {
                return (Control::DockerDesktopCli, None);
            }
            match docker_desktop_exe_for(cli) {
                Some(exe) if exe.is_file() => (Control::DockerDesktopExe(exe), None),
                _ => (Control::None, None),
            }
        }
        Engine::Podman => (
            capture(command(cli, &["machine", "list", "--format", "json"]), PROBE_TIMEOUT)
                .and_then(|(ok, out)| ok.then_some(out))
                .and_then(|out| podman_machine(&out))
                .map_or(Control::None, Control::PodmanMachine),
            None,
        ),
    }
}

/// Runs a command to completion or until `timeout`, killing it then. Errors carry stderr.
fn exec_timeout(cli: &Path, args: &[&str], timeout: Duration) -> Result<(), String> {
    let mut child = command(cli, args)
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| format!("{}: {e}", cli.display()))?;
    let stderr = child.stderr.take();
    let reader = thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut err) = stderr {
            let _ = err.read_to_string(&mut text);
        }
        text
    });
    let end = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(200)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{} {} timed out", cli.display(), args.join(" ")));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let err = reader.join().unwrap_or_default().trim().to_string();
    if status.success() {
        Ok(())
    } else if err.is_empty() {
        Err(format!("{} exited with {status}", cli.display()))
    } else {
        Err(err)
    }
}

/// Probes until the engine's running state is `want` or `timeout` passes.
fn await_running(inner: &Inner, cli: &Path, want: bool, timeout: Duration) -> bool {
    let end = Instant::now() + timeout;
    loop {
        if probe(cli) == want {
            return true;
        }
        if Instant::now() >= end || !inner.sleep(LIFECYCLE_POLL) {
            return false;
        }
    }
}

/// Starts or stops the engine, then waits until a probe agrees it did.
fn run_lifecycle(inner: &Inner, slot: &Slot, to: Lifecycle) -> Result<(), String> {
    let label = slot.engine.label();
    let want = to == Lifecycle::Starting;
    match (&slot.control, to) {
        (Control::DockerDesktopCli, Lifecycle::Starting) => {
            exec_timeout(&slot.cli, &["desktop", "start"], LIFECYCLE_TIMEOUT)?
        }
        (Control::DockerDesktopCli, Lifecycle::Stopping) => {
            exec_timeout(&slot.cli, &["desktop", "stop"], LIFECYCLE_TIMEOUT)?
        }
        (Control::DockerDesktopExe(exe), Lifecycle::Starting) => {
            // Docker Desktop runs as its own GUI process, so it is launched and left running
            // rather than waited on.
            let mut cmd = Command::new(exe);
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            prepare(&mut cmd);
            cmd.spawn().map_err(|e| format!("{}: {e}", exe.display()))?;
        }
        (Control::PodmanMachine(name), Lifecycle::Starting) => exec_timeout(
            &slot.cli,
            &["machine", "start", "--", name],
            LIFECYCLE_TIMEOUT,
        )?,
        (Control::PodmanMachine(name), Lifecycle::Stopping) => exec_timeout(
            &slot.cli,
            &["machine", "stop", "--", name],
            LIFECYCLE_TIMEOUT,
        )?,
        (Control::SystemdUser(unit), Lifecycle::Starting) => exec_timeout(
            Path::new("systemctl"),
            &["--user", "start", "--", unit],
            LIFECYCLE_TIMEOUT,
        )?,
        (Control::SystemdUser(unit), Lifecycle::Stopping) => exec_timeout(
            Path::new("systemctl"),
            &["--user", "stop", "--", unit],
            LIFECYCLE_TIMEOUT,
        )?,
        (_, Lifecycle::Starting) => return Err(format!("Bashboard cannot start {label} here")),
        (_, Lifecycle::Stopping) => return Err(format!("Bashboard cannot stop {label} here")),
    }
    // The start and stop commands can return before the engine answers `version`.
    if await_running(inner, &slot.cli, want, LIFECYCLE_TIMEOUT) {
        Ok(())
    } else if want {
        Err(format!("{label} did not start in time"))
    } else {
        Err(format!("{label} did not stop in time"))
    }
}

fn parse_action(action: &str) -> Result<&'static str, String> {
    match action {
        "start" => Ok("start"),
        "stop" => Ok("stop"),
        "restart" => Ok("restart"),
        other => Err(format!("unknown container action: {other}")),
    }
}

fn check_ids(ids: &[String]) -> Result<(), String> {
    match ids.iter().find(|id| id.is_empty() || id.starts_with('-')) {
        Some(id) => Err(format!("invalid container id: {id:?}")),
        None => Ok(()),
    }
}

fn with_ids<'a>(args: &[&'a str], ids: &'a [String]) -> Vec<&'a str> {
    args.iter()
        .copied()
        .chain(std::iter::once("--"))
        .chain(ids.iter().map(String::as_str))
        .collect()
}

fn list_engine(engine: Engine, cli: &Path) -> Result<Vec<Container>, String> {
    let text = exec(cli, &["ps", "-a", "--format", "json"])?;
    let mut list = match engine {
        Engine::Docker => parse_docker_ps(&text),
        Engine::Podman => parse_podman_ps(&text),
    };
    // An engine in WSL or a Podman machine labels its own Linux path, which is no folder here;
    // dropping it hides Fix with agent rather than opening an agent in a folder that fails.
    for c in &mut list {
        if c.working_dir.as_deref().is_some_and(|d| !Path::new(d).is_dir()) {
            c.working_dir = None;
        }
    }
    Ok(list)
}

fn stats_engine(engine: Engine, cli: &Path, ids: &[String]) -> Result<Vec<ContainerStats>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    check_ids(ids)?;
    let text = exec(
        cli,
        &with_ids(&["stats", "--no-stream", "--format", "json"], ids),
    )?;
    Ok(match engine {
        Engine::Docker => parse_docker_stats(&text),
        Engine::Podman => parse_podman_stats(&text),
    })
}

fn action_engine(cli: &Path, ids: &[String], verb: &str) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    check_ids(ids)?;
    exec(cli, &with_ids(&[verb], ids)).map(|_| ())
}

/// The only environment variables `container_db_env` reveals: enough to prefill a database
/// connection, and never a password.
const DB_ENV_KEYS: &[&str] = &[
    "POSTGRES_USER",
    "POSTGRES_DB",
    "MYSQL_USER",
    "MYSQL_DATABASE",
    "MARIADB_USER",
    "MARIADB_DATABASE",
];

/// The allow-listed variables from `inspect` output (either engine: a JSON array whose first
/// object holds `Config.Env` as `NAME=value` strings). Everything else, every password variable
/// included, is dropped here so it never reaches the page.
fn db_env_from_inspect(text: &str) -> HashMap<String, String> {
    let root: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    root.get(0)
        .and_then(|c| c.pointer("/Config/Env"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|entry| entry.split_once('='))
        .filter(|(name, _)| DB_ENV_KEYS.contains(name))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

/// Inspects the container on whichever running engine knows it.
fn db_env_engine(inner: &Inner, id: &str) -> Result<HashMap<String, String>, String> {
    check_ids(&[id.to_string()])?;
    let mut last = format!("no running engine has container {id}");
    for slot in inner.slots().into_iter().filter(|s| s.running) {
        match exec(&slot.cli, &["inspect", "--", id]) {
            Ok(text) => return Ok(db_env_from_inspect(&text)),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Trailing-edge debounce: each poke pushes the deadline out by the window, and `fire` reports
/// once after the deadline passes.
#[derive(Debug)]
struct Debounce {
    window: Duration,
    deadline: Option<Instant>,
}

impl Debounce {
    fn new(window: Duration) -> Self {
        Self {
            window,
            deadline: None,
        }
    }

    fn poke(&mut self, now: Instant) {
        self.deadline = Some(now + self.window);
    }

    /// Schedules a fire after `delay` instead of the window.
    fn poke_after(&mut self, now: Instant, delay: Duration) {
        self.deadline = Some(now + delay);
    }

    /// Time left before the pending deadline, or None when nothing is pending.
    fn remaining(&self, now: Instant) -> Option<Duration> {
        self.deadline.map(|d| d.saturating_duration_since(now))
    }

    fn fire(&mut self, now: Instant) -> bool {
        if self.deadline.is_some_and(|d| now >= d) {
            self.deadline = None;
            return true;
        }
        false
    }
}

/// Container event actions that leave `ps` output as it was. A container shell produces
/// `exec_*`, `attach`, and `resize` events that would otherwise refresh the list for nothing.
const QUIET_ACTIONS: &[&str] = &[
    "attach",
    "detach",
    "resize",
    "top",
    "export",
    "commit",
    "copy",
    "archive-path",
    "extract-to-dir",
    "mount",
    "unmount",
    "sync",
    "checkpoint",
    "cleanup",
    "init",
];

/// Whether an `events --format json` line can change the list. Docker names the action
/// `Action`, Podman `Status`; a line that is not JSON counts, so a format change over-refreshes
/// rather than going stale.
fn event_changes_list(line: &str) -> bool {
    let line = line.trim();
    if line.is_empty() {
        return false;
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return true;
    };
    let action = text(&v, &["Action", "Status", "status"]).to_ascii_lowercase();
    !(action.starts_with("exec_") || QUIET_ACTIONS.contains(&action.as_str()))
}

#[derive(Debug, Clone)]
struct Slot {
    engine: Engine,
    cli: PathBuf,
    running: bool,
    control: Control,
    start_command: Option<String>,
}

#[derive(Default)]
struct Inner {
    /// None until startup detection finishes; an engine with no CLI has no slot.
    engines: Mutex<Option<Vec<Slot>>>,
    detected: Condvar,
    logs: Mutex<HashMap<u32, Child>>,
    next_stream: AtomicU32,
    events: Mutex<HashMap<Engine, Child>>,
    stopping: AtomicBool,
    /// Engine starts and stops in flight.
    pending: Mutex<HashMap<Engine, Lifecycle>>,
    /// Engines whose watcher should re-probe now instead of at its next retry.
    pokes: Mutex<HashSet<Engine>>,
    /// Whether the front end shows container state in a shown window (`containers_watch`).
    watched: AtomicBool,
}

/// Detected engines, their running flags, and the live `logs` and `events` children.
#[derive(Default)]
pub struct ContainersState(Arc<Inner>);

impl Inner {
    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    fn slots(&self) -> Vec<Slot> {
        let guard = self.engines.lock_or_recover();
        let (guard, _) = self
            .detected
            .wait_timeout_while(guard, DETECTION_WAIT, |e| e.is_none())
            .unwrap();
        guard.clone().unwrap_or_default()
    }

    fn slot(&self, engine: Engine) -> Result<Slot, String> {
        self.slots()
            .into_iter()
            .find(|s| s.engine == engine)
            .ok_or_else(|| format!("{} is not available", engine.label()))
    }

    fn cli(&self, engine: Engine) -> Result<PathBuf, String> {
        self.slot(engine).map(|s| s.cli)
    }

    /// Records how an engine is controlled; true when it changed.
    fn set_control(
        &self,
        engine: Engine,
        (control, start_command): (Control, Option<String>),
    ) -> bool {
        let mut guard = self.engines.lock_or_recover();
        match guard.iter_mut().flatten().find(|s| s.engine == engine) {
            Some(slot) if slot.control != control || slot.start_command != start_command => {
                slot.control = control;
                slot.start_command = start_command;
                true
            }
            _ => false,
        }
    }

    /// Asks the engine's watcher to re-probe without waiting out its retry interval.
    fn poke(&self, engine: Engine) {
        self.pokes.lock_or_recover().insert(engine);
    }

    fn take_poke(&self, engine: Engine) -> bool {
        self.pokes.lock_or_recover().remove(&engine)
    }

    /// Records an engine's running flag; true when it changed.
    fn set_running(&self, engine: Engine, running: bool) -> bool {
        let mut guard = self.engines.lock_or_recover();
        match guard.iter_mut().flatten().find(|s| s.engine == engine) {
            Some(slot) if slot.running != running => {
                slot.running = running;
                true
            }
            _ => false,
        }
    }

    /// The list from every running engine. An engine whose `ps` fails is reported not running
    /// in this snapshot; its watcher still owns the stored flag.
    fn snapshot(&self) -> ContainersSnapshot {
        self.snapshot_checked().0
    }

    /// Like `snapshot`, plus whether a `ps` failed on an engine whose stored flag says running:
    /// nothing else will refresh that engine's state, so the caller should list again soon.
    fn snapshot_checked(&self) -> (ContainersSnapshot, bool) {
        let mut failed = false;
        let pending = self.pending.lock_or_recover().clone();
        let mut engines = Vec::new();
        let mut containers = Vec::new();
        for slot in self.slots() {
            let listed = if slot.running {
                list_engine(slot.engine, &slot.cli)
                    .inspect_err(|e| eprintln!("{} ps failed: {e}", slot.engine.cli()))
                    .ok()
            } else {
                None
            };
            failed |= slot.running && listed.is_none();
            engines.push(EngineState {
                engine: slot.engine,
                running: listed.is_some(),
                pending: pending.get(&slot.engine).copied(),
                can_start: slot.control.can_start(),
                can_stop: slot.control.can_stop(),
                start_command: slot.start_command.clone(),
            });
            containers.extend(listed.into_iter().flatten());
        }
        (
            ContainersSnapshot {
                engines,
                containers,
            },
            failed,
        )
    }

    /// Sleeps up to `total`; false once shutdown begins.
    fn sleep(&self, total: Duration) -> bool {
        self.sleep_unless_poked(None, total) != Wake::Stopping
    }

    /// Like `sleep`, but returns early when `engine` is poked.
    fn sleep_unless_poked(&self, engine: Option<Engine>, total: Duration) -> Wake {
        let end = Instant::now() + total;
        loop {
            if self.stopping() {
                return Wake::Stopping;
            }
            if engine.is_some_and(|e| self.take_poke(e)) {
                return Wake::Poked;
            }
            let now = Instant::now();
            if now >= end {
                return Wake::Elapsed;
            }
            thread::sleep((end - now).min(Duration::from_millis(250)));
        }
    }

    fn watched(&self) -> bool {
        self.watched.load(Ordering::SeqCst)
    }

    /// Records whether anyone watches; on a start, every engine re-probes at once.
    fn set_watched(&self, watched: bool) {
        if self.watched.swap(watched, Ordering::SeqCst) || !watched {
            return;
        }
        let engines: Vec<Engine> =
            self.engines.lock_or_recover().iter().flatten().map(|s| s.engine).collect();
        for engine in engines {
            self.poke(engine);
        }
    }

    fn end_logs(&self, stream_id: u32) {
        let child = self.logs.lock_or_recover().remove(&stream_id);
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Detects the engines and starts their watchers on a background thread.
pub fn init(app: &AppHandle) {
    let inner = app.state::<ContainersState>().0.clone();
    let app = app.clone();
    thread::spawn(move || {
        let slots: Vec<Slot> = ENGINES
            .iter()
            .filter_map(|&engine| {
                let cli = locate(engine)?;
                let running = probe(&cli);
                let (control, start_command) = detect_control(engine, &cli);
                Some(Slot {
                    engine,
                    cli,
                    running,
                    control,
                    start_command,
                })
            })
            .collect();
        *inner.engines.lock_or_recover() = Some(slots.clone());
        inner.detected.notify_all();
        let (tx, rx) = mpsc::channel();
        for slot in slots {
            let inner = inner.clone();
            let tx = tx.clone();
            thread::spawn(move || watch_engine(&inner, slot, &tx));
        }
        drop(tx);
        notify_loop(&inner, &app, &rx);
    });
}

/// Emits a fresh snapshot once changes settle; ends when every watcher has.
fn notify_loop(inner: &Inner, app: &AppHandle, changes: &mpsc::Receiver<()>) {
    let mut debounce = Debounce::new(CHANGE_DEBOUNCE);
    loop {
        let got = match debounce.remaining(Instant::now()) {
            None => changes
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            Some(left) => changes.recv_timeout(left),
        };
        match got {
            Ok(()) => debounce.poke(Instant::now()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        if inner.stopping() {
            return;
        }
        if debounce.fire(Instant::now()) {
            let (snapshot, ps_failed) = inner.snapshot_checked();
            if app.emit("containers://changed", snapshot).is_err() {
                return;
            }
            // The single debounce deadline keeps retries from stacking; a change event in the
            // meantime only pulls the next snapshot earlier.
            if ps_failed {
                debounce.poke_after(Instant::now(), SNAPSHOT_RETRY);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wake {
    Stopping,
    Poked,
    Elapsed,
}

/// The wait before the next probe of a stopped engine: RETRY_INTERVAL while watched, else
/// doubling with each unwatched miss up to IDLE_RETRY_MAX, so an installed but stopped engine
/// costs almost nothing while no one looks.
fn retry_delay(watched: bool, idle_misses: u32) -> Duration {
    if watched {
        return RETRY_INTERVAL;
    }
    RETRY_INTERVAL
        .saturating_mul(1u32 << idle_misses.min(16))
        .min(IDLE_RETRY_MAX)
}

/// Follows one engine's events while it runs, and re-probes it while it does not (see
/// `retry_delay`). A watched or poked probe also rechecks how the engine can be started, at most
/// every CONTROL_RECHECK, since a Podman machine can be created meanwhile.
fn watch_engine(inner: &Inner, slot: Slot, changed: &mpsc::Sender<()>) {
    let mut running = slot.running;
    let mut idle_misses = 0;
    let mut control_checked = Instant::now();
    loop {
        if running {
            if inner.set_running(slot.engine, true) {
                let _ = changed.send(());
            }
            follow_events(inner, &slot, changed);
            if inner.stopping() {
                return;
            }
            inner.set_running(slot.engine, false);
            let _ = changed.send(());
            idle_misses = 0;
        }
        let watched = inner.watched();
        let wake = inner.sleep_unless_poked(Some(slot.engine), retry_delay(watched, idle_misses));
        if wake == Wake::Stopping {
            return;
        }
        let poked = wake == Wake::Poked;
        let watched = inner.watched();
        idle_misses = if poked || watched { 0 } else { idle_misses.saturating_add(1) };
        running = probe(&slot.cli);
        let recheck = poked || (watched && control_checked.elapsed() >= CONTROL_RECHECK);
        if !running && recheck {
            control_checked = Instant::now();
            if inner.set_control(slot.engine, detect_control(slot.engine, &slot.cli)) {
                let _ = changed.send(());
            }
        }
    }
}

/// Starts or stops an engine, publishing the pending state while it runs. The watcher stays
/// the owner of the running flag: a start pokes it to probe and follow events at once, and a
/// stop ends its `events` child, which it notices on its own.
fn engine_lifecycle(
    inner: &Inner,
    app: &AppHandle,
    engine: Engine,
    to: Lifecycle,
) -> Result<(), String> {
    let slot = inner.slot(engine)?;
    {
        let mut pending = inner.pending.lock_or_recover();
        if pending.contains_key(&engine) {
            return Err(format!(
                "{} is already starting or stopping",
                engine.label()
            ));
        }
        pending.insert(engine, to);
    }
    let _ = app.emit("containers://changed", inner.snapshot());
    let result = run_lifecycle(inner, &slot, to);
    if to == Lifecycle::Starting && result.is_ok() {
        inner.poke(engine);
        // Holds the pending state until the watcher takes the flag, so the snapshot that
        // clears it already lists the containers.
        let end = Instant::now() + PROBE_TIMEOUT;
        while !inner.slot(engine).is_ok_and(|s| s.running) && Instant::now() < end {
            if !inner.sleep(Duration::from_millis(200)) {
                break;
            }
        }
    }
    inner.pending.lock_or_recover().remove(&engine);
    let _ = app.emit("containers://changed", inner.snapshot());
    result
}

/// Runs the engine's `events` child until it exits or is killed.
fn follow_events(inner: &Inner, slot: &Slot, changed: &mpsc::Sender<()>) {
    let mut cmd = command(
        &slot.cli,
        &["events", "--filter", "type=container", "--format", "json"],
    );
    cmd.stderr(Stdio::null());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{} events failed to start: {e}", slot.engine.cli());
            return;
        }
    };
    let stdout = child.stdout.take();
    {
        let mut events = inner.events.lock_or_recover();
        // Checked under the lock so a shutdown that has already drained the map cannot miss
        // this child.
        if inner.stopping() || stdout.is_none() {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        events.insert(slot.engine, child);
    }
    for line in BufReader::new(stdout.unwrap()).split(b'\n') {
        let Ok(line) = line else {
            break;
        };
        if event_changes_list(&String::from_utf8_lossy(&line)) && changed.send(()).is_err() {
            break;
        }
    }
    let child = inner.events.lock_or_recover().remove(&slot.engine);
    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Kills every `logs` and `events` child: Windows does not end a child when its parent exits.
pub fn shutdown(app: &AppHandle) {
    let inner = &app.state::<ContainersState>().0;
    inner.stopping.store(true, Ordering::SeqCst);
    let events: Vec<Child> = inner
        .events
        .lock()
        .unwrap()
        .drain()
        .map(|(_, c)| c)
        .collect();
    let logs: Vec<Child> = inner.logs.lock_or_recover().drain().map(|(_, c)| c).collect();
    for mut child in events.into_iter().chain(logs) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

async fn blocking<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Copies a pipe to the page until the pipe closes; when the page stops listening, ends the
/// stream so the child does not run on unread.
fn pump(mut pipe: impl Read, on_data: &Channel<InvokeResponseBody>, inner: &Inner, id: u32) {
    let mut buf = [0u8; 8192];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                if on_data
                    .send(InvokeResponseBody::Raw(buf[..n].to_vec()))
                    .is_err()
                {
                    inner.end_logs(id);
                    return;
                }
            }
        }
    }
}

fn start_logs(
    inner: &Arc<Inner>,
    engine: Engine,
    id: String,
    on_data: Channel<InvokeResponseBody>,
) -> Result<u32, String> {
    let cli = inner.cli(engine)?;
    let ids = [id];
    check_ids(&ids)?;
    let mut child = command(&cli, &with_ids(&["logs", "-f", "--tail", "500"], &ids))
        .spawn()
        .map_err(|e| format!("{}: {e}", cli.display()))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stream_id = inner.next_stream.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let mut logs = inner.logs.lock_or_recover();
        if inner.stopping() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the app is closing".into());
        }
        logs.insert(stream_id, child);
    }
    let pipes: Vec<Box<dyn Read + Send>> = [
        stdout.map(|p| Box::new(p) as Box<dyn Read + Send>),
        stderr.map(|p| Box::new(p) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    .collect();
    let pumps: Vec<_> = pipes
        .into_iter()
        .map(|pipe| {
            let (inner, on_data) = (inner.clone(), on_data.clone());
            thread::spawn(move || pump(pipe, &on_data, &inner, stream_id))
        })
        .collect();
    let inner = inner.clone();
    thread::spawn(move || {
        for p in pumps {
            let _ = p.join();
        }
        inner.end_logs(stream_id);
    });
    Ok(stream_id)
}

#[tauri::command]
pub async fn containers_list(
    state: State<'_, ContainersState>,
) -> Result<ContainersSnapshot, String> {
    let inner = state.0.clone();
    blocking(move || Ok(inner.snapshot())).await
}

/// The container list as `containers_list` returns it. It runs `docker ps` and the like, so
/// callers stay off the main thread. For the `bb` resolvers, which answer from the core.
pub fn snapshot_blocking(state: &ContainersState) -> ContainersSnapshot {
    state.0.snapshot()
}

/// Words that say nothing about which container ("the api container"), on top of the common
/// filler the keyword helper drops.
const RESOLVE_FILLER: &[&str] = &["container", "containers"];

/// The most matches an ambiguity error lists.
const MAX_LISTED: usize = 8;

/// How strongly one keyword matches a container: 0 for no match. Names and compose services say
/// the most, then the compose project, the image, and published ports.
fn keyword_score(word: &str, c: &Container) -> u32 {
    use crate::keywords::{contains_word, is_whole_word};
    let field = |text: &str, whole: u32, part: u32| {
        if is_whole_word(text, word) {
            whole
        } else if contains_word(text, word) {
            part
        } else {
            0
        }
    };
    let mut best = field(&c.name, 4, 3);
    if let Some(service) = &c.service {
        best = best.max(field(service, 4, 3));
    }
    if let Some(project) = &c.project {
        best = best.max(field(project, 3, 2));
    }
    best = best.max(field(&c.image, 2, 1));
    if let Ok(port) = word.trim_start_matches(':').parse::<u16>() {
        for p in &c.ports {
            if p.host == port {
                best = best.max(4);
            } else if p.container == port {
                best = best.max(2);
            }
        }
    }
    best
}

fn describe_container(c: &Container) -> String {
    let mut line = format!("{} (id {}, {}, {}", c.name, c.id, c.engine.cli(), c.image);
    if c.state != ContainerState::Running {
        line.push_str(&format!(", {}", c.status_text));
    }
    line.push(')');
    line
}

fn ambiguous_containers(found: &[&Container]) -> String {
    let mut lines: Vec<String> =
        found.iter().take(MAX_LISTED).map(|c| format!("  {}", describe_container(c))).collect();
    if found.len() > MAX_LISTED {
        lines.push(format!("  and {} more", found.len() - MAX_LISTED));
    }
    format!("{} containers match; pass one's name or id:\n{}", found.len(), lines.join("\n"))
}

/// The container `query` names (docs/design/containers.md section 3.10): an id, an exact name
/// (then ignoring case), a unique id prefix, then keywords ("api", "redis :6379"), each of which
/// must match the name, compose service or project, image, or a published port. Ties go to a
/// lone running container, else they are listed for the caller to choose from. No error repeats
/// the query, since an agent may pass anything where a name belongs.
pub fn resolve_container(list: &[Container], query: &str) -> Result<Container, String> {
    let query = query.trim();
    if list.is_empty() {
        return Err("No containers are listed; an engine may not be running.".to_string());
    }
    if query.is_empty() {
        return Err("Name a container by id, name, or keywords.".to_string());
    }
    if let Some(c) = list.iter().find(|c| c.id.eq_ignore_ascii_case(query)) {
        return Ok(c.clone());
    }
    for exact in [
        list.iter().filter(|c| c.name == query).collect::<Vec<_>>(),
        list.iter().filter(|c| c.name.eq_ignore_ascii_case(query)).collect::<Vec<_>>(),
    ] {
        match exact.as_slice() {
            [] => {}
            [one] => return Ok((*one).clone()),
            many => return Err(ambiguous_containers(many)),
        }
    }
    // Short of four characters a prefix is as likely a name fragment as an id.
    if query.len() >= 4 && query.chars().all(|c| c.is_ascii_hexdigit()) {
        let lower = query.to_ascii_lowercase();
        let by_prefix: Vec<&Container> =
            list.iter().filter(|c| c.id.to_ascii_lowercase().starts_with(&lower)).collect();
        if let [one] = by_prefix.as_slice() {
            return Ok((*one).clone());
        }
    }

    let words = crate::keywords::keywords(query, RESOLVE_FILLER);
    let mut found: Vec<(&Container, u32)> = Vec::new();
    for c in list {
        let scores: Vec<u32> = words.iter().map(|w| keyword_score(w, c)).collect();
        if scores.iter().all(|s| *s > 0) {
            found.push((c, scores.iter().sum()));
        }
    }
    if found.is_empty() {
        return Err("No container matches that id, name, or keywords.".to_string());
    }
    let best = found.iter().map(|(_, s)| *s).max().unwrap_or(0);
    found.retain(|(_, s)| *s == best);
    if let [(one, _)] = found.as_slice() {
        return Ok((*one).clone());
    }
    let running: Vec<&Container> =
        found.iter().map(|(c, _)| *c).filter(|c| c.state == ContainerState::Running).collect();
    if let [one] = running.as_slice() {
        return Ok((*one).clone());
    }
    let mut tied: Vec<&Container> = found.iter().map(|(c, _)| *c).collect();
    tied.sort_by(|a, b| a.name.cmp(&b.name));
    Err(ambiguous_containers(&tied))
}

/// Whether the front end shows container state (a Containers pane expanded or the dashboard
/// section on screen) in a shown window; a stopped engine is probed often only while it does.
#[tauri::command]
pub fn containers_watch(state: State<'_, ContainersState>, watching: bool) {
    state.0.set_watched(watching);
}

#[tauri::command]
pub async fn containers_action(
    state: State<'_, ContainersState>,
    engine: Engine,
    ids: Vec<String>,
    action: String,
) -> Result<(), String> {
    let verb = parse_action(&action)?;
    let inner = state.0.clone();
    blocking(move || action_engine(&inner.cli(engine)?, &ids, verb)).await
}

#[tauri::command]
pub async fn containers_engine_start(
    app: AppHandle,
    state: State<'_, ContainersState>,
    engine: Engine,
) -> Result<(), String> {
    let inner = state.0.clone();
    blocking(move || engine_lifecycle(&inner, &app, engine, Lifecycle::Starting)).await
}

#[tauri::command]
pub async fn containers_engine_stop(
    app: AppHandle,
    state: State<'_, ContainersState>,
    engine: Engine,
) -> Result<(), String> {
    let inner = state.0.clone();
    blocking(move || engine_lifecycle(&inner, &app, engine, Lifecycle::Stopping)).await
}

#[tauri::command]
pub async fn containers_logs(
    state: State<'_, ContainersState>,
    engine: Engine,
    id: String,
    on_data: Channel<InvokeResponseBody>,
) -> Result<u32, String> {
    let inner = state.0.clone();
    blocking(move || start_logs(&inner, engine, id, on_data)).await
}

#[tauri::command]
pub async fn containers_logs_stop(
    state: State<'_, ContainersState>,
    stream_id: u32,
) -> Result<(), String> {
    let inner = state.0.clone();
    blocking(move || {
        inner.end_logs(stream_id);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn containers_stats(
    state: State<'_, ContainersState>,
    engine: Engine,
    ids: Vec<String>,
) -> Result<Vec<ContainerStats>, String> {
    let inner = state.0.clone();
    blocking(move || stats_engine(engine, &inner.cli(engine)?, &ids)).await
}

/// The database-related environment of a container (`DB_ENV_KEYS` only), to prefill a connection.
#[tauri::command]
pub async fn container_db_env(
    state: State<'_, ContainersState>,
    id: String,
) -> Result<HashMap<String, String>, String> {
    let inner = state.0.clone();
    blocking(move || db_env_engine(&inner, &id)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCKER_PS: &str = include_str!("../fixtures/containers/docker_ps.jsonl");
    const DOCKER_STATS: &str = include_str!("../fixtures/containers/docker_stats.jsonl");
    const PODMAN_PS: &str = include_str!("../fixtures/containers/podman_ps.json");
    const PODMAN_STATS: &str = include_str!("../fixtures/containers/podman_stats.json");

    fn by_name<'a>(list: &'a [Container], name: &str) -> &'a Container {
        list.iter().find(|c| c.name == name).expect(name)
    }

    #[test]
    fn stopped_engine_probes_back_off_while_unwatched() {
        assert_eq!(retry_delay(true, 7), RETRY_INTERVAL);
        assert_eq!(retry_delay(false, 0), Duration::from_secs(10));
        assert_eq!(retry_delay(false, 1), Duration::from_secs(20));
        assert_eq!(retry_delay(false, 4), Duration::from_secs(160));
        assert_eq!(retry_delay(false, 5), IDLE_RETRY_MAX);
        assert_eq!(retry_delay(false, u32::MAX), IDLE_RETRY_MAX);
    }

    #[test]
    fn starting_to_watch_pokes_every_engine_once() {
        let inner = Inner::default();
        let slot = |engine| Slot {
            engine,
            cli: PathBuf::new(),
            running: false,
            control: Control::None,
            start_command: None,
        };
        *inner.engines.lock_or_recover() = Some(vec![slot(Engine::Docker), slot(Engine::Podman)]);
        inner.set_watched(true);
        assert!(inner.take_poke(Engine::Docker) && inner.take_poke(Engine::Podman));
        // Already watched, and stopping watching: no new probe.
        inner.set_watched(true);
        inner.set_watched(false);
        assert!(!inner.take_poke(Engine::Docker));
        assert_eq!(inner.sleep_unless_poked(Some(Engine::Docker), Duration::ZERO), Wake::Elapsed);
    }

    fn tcp(host: u16, container: u16) -> Port {
        Port {
            host,
            container,
            protocol: "tcp".into(),
        }
    }

    #[test]
    fn docker_ps_fixture() {
        let list = parse_docker_ps(DOCKER_PS);
        assert_eq!(list.len(), 4);
        let web = by_name(&list, "bashboard-test-web");
        assert_eq!(web.engine, Engine::Docker);
        assert_eq!(web.id, "a9e523308c0d");
        assert_eq!(web.image, "nginx:alpine");
        assert_eq!(web.state, ContainerState::Running);
        assert_eq!(web.status_text, "Up 5 seconds");
        assert_eq!(web.project.as_deref(), Some("bashboard-test-proj"));
        assert_eq!(web.service.as_deref(), Some("web"));
        assert_eq!(web.ports, vec![tcp(18080, 80)]);
        assert_eq!(
            by_name(&list, "bashboard-test-made").state,
            ContainerState::Created
        );
    }

    #[test]
    fn docker_container_with_no_published_ports_or_compose_labels() {
        let list = parse_docker_ps(DOCKER_PS);
        let plain = by_name(&list, "bashboard-test-plain");
        assert!(plain.ports.is_empty());
        assert_eq!(plain.project, None);
        assert_eq!(plain.service, None);
        let cache = by_name(&list, "bashboard-test-cache");
        assert!(cache.ports.is_empty());
        assert_eq!(cache.service.as_deref(), Some("cache"));
    }

    #[test]
    fn docker_ports_dedupe_ipv4_and_ipv6() {
        let ports = docker_ports("0.0.0.0:8080->80/tcp, :::8080->80/tcp, [::]:8080->80/tcp");
        assert_eq!(ports, vec![tcp(8080, 80)]);
        let ports = docker_ports("0.0.0.0:53->53/udp, 0.0.0.0:53->53/tcp, 6379/tcp");
        assert_eq!(ports.len(), 2);
        assert_eq!(ports[0].protocol, "udp");
    }

    #[test]
    fn docker_port_ranges_expand_pairwise() {
        let ports = docker_ports("0.0.0.0:8000-8002->9000-9002/tcp");
        assert_eq!(ports.len(), 3);
        assert_eq!(ports[2], tcp(8002, 9002));
        assert!(docker_ports("0.0.0.0:8000-8002->9000/tcp").is_empty());
    }

    #[test]
    fn docker_malformed_line_is_skipped() {
        let good = DOCKER_PS.lines().next().unwrap();
        let text = format!("not json\n{{\"ID\":\"x\"\n{good}\n[1,2]\n\n");
        assert_eq!(parse_docker_ps(&text).len(), 1);
    }

    #[test]
    fn docker_missing_fields_degrade_the_row() {
        let list = parse_docker_ps("{\"ID\":\"abc\"}\n{\"Names\":\"n\",\"State\":\"removing\"}");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "abc");
        assert_eq!(list[0].name, "");
        assert_eq!(list[0].state, ContainerState::Unknown);
        assert_eq!(list[1].state, ContainerState::Unknown);
        assert!(list[1].ports.is_empty());
    }

    #[test]
    fn all_docker_states() {
        for (s, want) in [
            ("running", ContainerState::Running),
            ("paused", ContainerState::Paused),
            ("exited", ContainerState::Exited),
            ("created", ContainerState::Created),
            ("restarting", ContainerState::Restarting),
            ("dead", ContainerState::Dead),
            ("whatever", ContainerState::Unknown),
        ] {
            let line = format!("{{\"ID\":\"a\",\"State\":\"{s}\"}}");
            assert_eq!(parse_docker_ps(&line)[0].state, want, "{s}");
        }
    }

    #[test]
    fn podman_ps_fixture() {
        let list = parse_podman_ps(PODMAN_PS);
        assert_eq!(list.len(), 4);
        let web = by_name(&list, "myapp_web_1");
        assert_eq!(web.engine, Engine::Podman);
        assert_eq!(web.state, ContainerState::Running);
        assert_eq!(web.status_text, "Up 3 hours");
        assert_eq!(web.project.as_deref(), Some("myapp"));
        assert_eq!(web.service.as_deref(), Some("web"));
        assert_eq!(web.ports, vec![tcp(8080, 80)]);
        let range = by_name(&list, "ranged");
        assert_eq!(range.ports.len(), 3);
        assert_eq!(
            range.ports[2],
            Port {
                host: 9002,
                container: 7002,
                protocol: "udp".into()
            }
        );
        let plain = by_name(&list, "plain");
        assert!(plain.ports.is_empty());
        assert_eq!(plain.project, None);
        assert_eq!(by_name(&list, "stopped-one").state, ContainerState::Exited);
    }

    #[test]
    fn podman_prefers_docker_compose_labels_and_tolerates_garbage() {
        let text = r#"[{"Id":"1","Names":["a"],"Labels":{"com.docker.compose.project":"d","io.podman.compose.project":"p","io.podman.compose.service":"s"}}, 7, null, "x"]"#;
        let list = parse_podman_ps(text);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].project.as_deref(), Some("d"));
        assert_eq!(list[0].service.as_deref(), Some("s"));
        assert!(parse_podman_ps("not json").is_empty());
        assert!(parse_podman_ps("{}").is_empty());
        let nulls = parse_podman_ps(r#"[{"Id":"1","Names":null,"Ports":null,"Labels":null}]"#);
        assert!(nulls[0].name.is_empty());
    }

    #[test]
    fn compose_working_dir_from_either_engine() {
        let docker = parse_docker_ps(
            r#"{"ID":"1","Names":"a","Labels":"com.docker.compose.project=p,com.docker.compose.project.working_dir=C:/src/app"}"#,
        );
        assert_eq!(docker[0].working_dir.as_deref(), Some("C:/src/app"));
        let podman = parse_podman_ps(
            r#"[{"Id":"1","Names":["a"],"Labels":{"com.docker.compose.project.working_dir":"/home/me/app"}}]"#,
        );
        assert_eq!(podman[0].working_dir.as_deref(), Some("/home/me/app"));
        assert_eq!(parse_docker_ps(DOCKER_PS)[0].working_dir, None);
        let blank = parse_docker_ps(r#"{"ID":"1","Labels":"com.docker.compose.project.working_dir="}"#);
        assert_eq!(blank[0].working_dir, None);
    }

    #[test]
    fn docker_stats_fixture() {
        let stats = parse_docker_stats(DOCKER_STATS);
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0].id, "a9e523308c0d");
        assert_eq!(stats[0].cpu_percent, Some(0.0));
        assert_eq!(stats[0].mem_usage.as_deref(), Some("17.21MiB / 7.756GiB"));
        assert_eq!(stats[0].mem_percent, Some(0.22));
        assert_eq!(stats[1].cpu_percent, Some(0.33));
    }

    #[test]
    fn podman_stats_fixture_accepts_text_and_numbers() {
        let stats = parse_podman_stats(PODMAN_STATS);
        assert_eq!(stats.len(), 3);
        assert_eq!(stats[0].engine, Engine::Podman);
        assert_eq!(stats[0].cpu_percent, Some(1.23));
        assert_eq!(stats[0].mem_usage.as_deref(), Some("12.5MB / 8.2GB"));
        assert_eq!(stats[0].mem_percent, Some(0.15));
        assert_eq!(stats[1].cpu_percent, Some(2.5));
        assert_eq!(stats[1].mem_percent, Some(0.4));
        assert_eq!(stats[2].cpu_percent, None);
        assert_eq!(stats[2].mem_usage, None);
    }

    #[test]
    fn stats_skip_malformed_input() {
        let one = parse_docker_stats("junk\n{\"ID\":\"a\",\"CPUPerc\":\"--\"}");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].cpu_percent, None);
        assert!(parse_podman_stats("nope").is_empty());
    }

    #[test]
    fn serializes_camel_case() {
        let v = serde_json::to_value(&parse_docker_ps(DOCKER_PS)[0]).unwrap();
        assert!(v.get("statusText").is_some());
        assert_eq!(v["engine"], "docker");
        let s = serde_json::to_value(&parse_docker_stats(DOCKER_STATS)[0]).unwrap();
        assert!(s.get("cpuPercent").is_some() && s.get("memUsage").is_some());
    }

    #[test]
    fn debounce_poke_after_schedules_a_delayed_fire_that_a_change_pulls_earlier() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut d = Debounce::new(ms(300));
        d.poke_after(t0, ms(3000));
        assert!(!d.fire(t0 + ms(2999)));
        d.poke(t0 + ms(1000));
        assert!(d.fire(t0 + ms(1300)));
        assert!(!d.fire(t0 + ms(5000)));
    }

    #[test]
    fn debounce_fires_once_after_the_last_poke_settles() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut d = Debounce::new(ms(300));
        assert_eq!(d.remaining(t0), None);
        assert!(!d.fire(t0));
        d.poke(t0);
        d.poke(t0 + ms(200));
        assert_eq!(d.remaining(t0 + ms(250)), Some(ms(250)));
        assert!(!d.fire(t0 + ms(400)));
        assert!(d.fire(t0 + ms(500)));
        assert!(!d.fire(t0 + ms(900)));
        assert_eq!(d.remaining(t0 + ms(900)), None);
        d.poke(t0 + ms(1000));
        assert_eq!(d.remaining(t0 + ms(2000)), Some(Duration::ZERO));
        assert!(d.fire(t0 + ms(2000)));
    }

    #[test]
    fn unknown_actions_are_rejected() {
        assert_eq!(parse_action("start"), Ok("start"));
        assert_eq!(parse_action("stop"), Ok("stop"));
        assert_eq!(parse_action("restart"), Ok("restart"));
        for bad in ["rm", "kill", "", "Start", "start --force"] {
            assert!(
                parse_action(bad)
                    .unwrap_err()
                    .contains("unknown container action")
            );
        }
    }

    #[test]
    fn ids_follow_a_separator_and_flags_are_refused() {
        let ids = vec!["abc".to_string(), "def".to_string()];
        assert_eq!(with_ids(&["stop"], &ids), vec!["stop", "--", "abc", "def"]);
        assert!(check_ids(&ids).is_ok());
        assert!(check_ids(&["--rm".to_string()]).is_err());
        assert!(check_ids(&[String::new()]).is_err());
    }

    #[test]
    fn version_output_decides_running() {
        let up = r#"{"Client":{"Version":"29"},"Server":{"Version":"29"}}"#;
        let down = r#"{"Client":{"Version":"29"},"Server":null}"#;
        assert!(version_says_running(true, up));
        assert!(!version_says_running(true, down));
        assert!(!version_says_running(false, up));
        assert!(version_says_running(true, "not json"));
        assert!(version_says_running(true, r#"{"Client":{}}"#));
    }

    #[test]
    fn events_that_cannot_change_the_list_are_quiet() {
        let docker = |a: &str| format!(r#"{{"Type":"container","Action":"{a}","id":"x"}}"#);
        let podman = |s: &str| format!(r#"{{"Type":"container","Status":"{s}","ID":"x"}}"#);
        for a in [
            "start",
            "stop",
            "die",
            "destroy",
            "create",
            "rename",
            "health_status: healthy",
        ] {
            assert!(event_changes_list(&docker(a)), "{a}");
        }
        for s in ["start", "died", "remove", "pause"] {
            assert!(event_changes_list(&podman(s)), "{s}");
        }
        for a in [
            "exec_create: sh",
            "exec_start: sh -c x",
            "exec_die",
            "attach",
            "resize",
        ] {
            assert!(!event_changes_list(&docker(a)), "{a}");
        }
        assert!(!event_changes_list(&podman("cleanup")));
        assert!(!event_changes_list("  "));
        assert!(event_changes_list("container start abc (image=nginx)"));
    }

    #[test]
    fn db_env_keeps_only_the_allow_listed_names_and_never_a_password() {
        let env = db_env_from_inspect(include_str!("../fixtures/containers/docker_inspect.json"));
        assert_eq!(env.len(), 1);
        assert_eq!(env["POSTGRES_DB"], "probe");
        assert!(!env.contains_key("POSTGRES_PASSWORD"));

        let all = r#"[{"Config":{"Env":[
            "POSTGRES_USER=app","POSTGRES_PASSWORD=s3cret","POSTGRES_DB=shop",
            "MYSQL_USER=m","MYSQL_PASSWORD=p","MYSQL_ROOT_PASSWORD=r","MYSQL_DATABASE=md",
            "MARIADB_USER=a","MARIADB_PASSWORD=p","MARIADB_ROOT_PASSWORD=r","MARIADB_DATABASE=ad",
            "MARIADB_ROOT_PASSWORD_HASH=h","POSTGRES_PASSWORD_FILE=/run/x","POSTGRES_DB_X=no",
            "NOEQUALS","POSTGRES_USER_EXTRA=a=b"]}}]"#;
        let env = db_env_from_inspect(all);
        let mut names: Vec<_> = env.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["MARIADB_DATABASE", "MARIADB_USER", "MYSQL_DATABASE", "MYSQL_USER", "POSTGRES_DB", "POSTGRES_USER"]
        );
        assert_eq!(env["POSTGRES_USER"], "app");
        assert_eq!(env["MYSQL_DATABASE"], "md");
        assert_eq!(env["MARIADB_USER"], "a");
    }

    #[test]
    fn db_env_tolerates_odd_inspect_output() {
        assert!(db_env_from_inspect("").is_empty());
        assert!(db_env_from_inspect("[]").is_empty());
        assert!(db_env_from_inspect(r#"[{"Config":{"Env":null}}]"#).is_empty());
        assert!(db_env_from_inspect(r#"[{"Config":{}}]"#).is_empty());
    }

    #[test]
    fn finds_a_program_on_the_path() {
        let dir = std::env::temp_dir().join(format!("bashboard-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("docker.exe"), b"").unwrap();
        let path = std::env::join_paths([dir.join("missing"), dir.clone()]).unwrap();
        assert_eq!(find_in(&path, "docker.exe"), Some(dir.join("docker.exe")));
        assert_eq!(find_in(&path, "podman.exe"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Removes the throwaway container on drop, so a failed assertion still cleans up.
    struct Throwaway<'a> {
        cli: &'a Path,
        name: String,
    }

    impl Drop for Throwaway<'_> {
        fn drop(&mut self) {
            if self.name.starts_with("bashboard-test-") {
                let _ = exec(self.cli, &["rm", "-f", "--", &self.name]);
            }
        }
    }

    #[test]
    #[ignore = "needs Docker running and the postgres:17-alpine image present"]
    fn live_docker_db_env_drops_the_password() {
        let cli = locate(Engine::Docker).expect("docker on PATH");
        assert!(probe(&cli), "Docker is not running");
        let name = format!("bashboard-test-dbenv-{}", std::process::id());
        let _guard = Throwaway {
            cli: &cli,
            name: name.clone(),
        };
        exec(
            &cli,
            &[
                "run",
                "-d",
                "--pull",
                "never",
                "--name",
                &name,
                "-e",
                "POSTGRES_PASSWORD=x",
                "-e",
                "POSTGRES_DB=probe",
                "postgres:17-alpine",
            ],
        )
        .expect("docker run");
        let env = db_env_from_inspect(&exec(&cli, &["inspect", "--", &name]).unwrap());
        assert_eq!(env.len(), 1);
        assert_eq!(env["POSTGRES_DB"], "probe");
    }

    #[test]
    #[ignore = "needs Docker running and the redis:7-alpine image present"]
    fn live_docker_lists_acts_on_and_removes_a_throwaway_container() {
        let cli = locate(Engine::Docker).expect("docker on PATH");
        assert!(probe(&cli), "Docker is not running");
        let name = format!("bashboard-test-live-{}", std::process::id());
        assert!(name.starts_with("bashboard-test-"));
        let guard = Throwaway {
            cli: &cli,
            name: name.clone(),
        };
        exec(
            &cli,
            &[
                "run",
                "-d",
                "--pull",
                "never",
                "--name",
                &name,
                "redis:7-alpine",
            ],
        )
        .expect("docker run");
        let find = || {
            list_engine(Engine::Docker, &cli)
                .unwrap()
                .into_iter()
                .find(|c| c.name == name)
        };
        let c = find().expect("listed");
        assert_eq!(c.state, ContainerState::Running);
        assert_eq!(c.image, "redis:7-alpine");
        let ids = vec![c.id.clone()];
        let stats = stats_engine(Engine::Docker, &cli, &ids).unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].id, c.id);
        action_engine(&cli, &ids, "stop").unwrap();
        assert_eq!(find().expect("still listed").state, ContainerState::Exited);
        drop(guard);
        assert!(find().is_none());
    }

    #[test]
    fn podman_machine_prefers_the_default_then_the_first() {
        let list = r#"[{"Name":"a","Default":false},{"Name":"b","Default":true}]"#;
        assert_eq!(podman_machine(list).as_deref(), Some("b"));
        let none_default = r#"[{"Name":"podman-machine-default","Default":false}]"#;
        assert_eq!(
            podman_machine(none_default).as_deref(),
            Some("podman-machine-default")
        );
        assert_eq!(podman_machine("[]"), None);
        assert_eq!(podman_machine("not json"), None);
        assert_eq!(podman_machine(r#"[{"Name":""}]"#), None);
    }

    #[cfg(windows)]
    #[test]
    fn docker_desktop_exe_sits_three_levels_above_the_cli() {
        let cli = Path::new(r"C:\Program Files\Docker\Docker\resources\bin\docker.exe");
        assert_eq!(
            docker_desktop_exe_for(cli),
            Some(PathBuf::from(
                r"C:\Program Files\Docker\Docker\Docker Desktop.exe"
            ))
        );
        assert_eq!(docker_desktop_exe_for(Path::new("docker.exe")), None);
    }

    #[test]
    fn only_the_cli_controls_can_stop() {
        assert!(!Control::None.can_start());
        assert!(Control::DockerDesktopExe(PathBuf::from("x")).can_start());
        assert!(!Control::DockerDesktopExe(PathBuf::from("x")).can_stop());
        assert!(Control::DockerDesktopCli.can_stop());
        assert!(Control::PodmanMachine("m".into()).can_stop());
        assert!(Control::SystemdUser("docker.service".into()).can_start());
        assert!(Control::SystemdUser("docker.service".into()).can_stop());
    }

    fn user(unit: &str) -> Control {
        Control::SystemdUser(unit.to_string())
    }

    #[test]
    fn desktop_help_is_told_from_dockers_general_help() {
        let desktop = "\nUsage:  docker desktop COMMAND\n\nDocker Desktop\n\nCommands:\n  start       Start Docker Desktop\n";
        let general = "\nUsage:  docker [OPTIONS] COMMAND\n\nA self-sufficient runtime for containers\n\nCommands:\n  start       Start one or more stopped containers\n";
        assert!(is_desktop_help(desktop));
        assert!(!is_desktop_help(general));
        assert!(!is_desktop_help(""));
    }

    #[test]
    fn the_docker_desktop_command_wins_on_linux() {
        let all = ["docker.service", "docker-desktop.service"];
        assert_eq!(linux_control(true, &all, true), (Control::DockerDesktopCli, None));
    }

    #[test]
    fn a_user_docker_desktop_unit_beats_rootless_docker() {
        let both = ["docker.service", "docker-desktop.service"];
        assert_eq!(
            linux_control(false, &both, true),
            (user("docker-desktop.service"), None)
        );
        assert_eq!(
            linux_control(false, &["docker-desktop.service"], false),
            (user("docker-desktop.service"), None)
        );
    }

    #[test]
    fn a_rootless_user_unit_controls_docker() {
        assert_eq!(
            linux_control(false, &["docker.service"], true),
            (user("docker.service"), None)
        );
    }

    #[test]
    fn only_a_system_unit_gives_the_command_and_no_control() {
        let (control, command) = linux_control(false, &[], true);
        assert_eq!(control, Control::None);
        assert_eq!(command.as_deref(), Some("sudo systemctl start docker"));
    }

    #[test]
    fn nothing_found_gives_neither() {
        assert_eq!(linux_control(false, &[], false), (Control::None, None));
        assert_eq!(
            linux_control(false, &["podman.socket"], false),
            (Control::None, None)
        );
    }

    #[test]
    fn unit_files_output_is_matched_by_unit_name() {
        let out = "docker.service                 disabled enabled\n";
        assert!(unit_listed(out, "docker.service"));
        assert!(!unit_listed(out, "docker-desktop.service"));
        assert!(!unit_listed("", "docker.service"));
        assert!(!unit_listed("mydocker.service enabled enabled", "docker.service"));
    }

    #[test]
    fn engine_state_serializes_the_start_command() {
        let state = |start_command: Option<&str>| EngineState {
            engine: Engine::Docker,
            running: false,
            pending: None,
            can_start: false,
            can_stop: false,
            start_command: start_command.map(str::to_string),
        };
        let v = serde_json::to_value(state(Some("sudo systemctl start docker"))).unwrap();
        assert_eq!(v["startCommand"], "sudo systemctl start docker");
        assert!(serde_json::to_value(state(None)).unwrap()["startCommand"].is_null());
    }

    /// A shell script named `name` in a fresh temp dir, for standing in for a CLI.
    #[cfg(unix)]
    fn fake_tool(tag: &str, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("bashboard-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn a_docker_whose_version_fails_is_not_running_and_has_no_control() {
        let docker = fake_tool("docker-fail", "docker", "exit 1");
        // A systemctl that fails stands in for a machine with no user bus, such as WSL.
        let systemctl = fake_tool("systemctl-fail", "systemctl", "echo 'Failed to connect to bus' >&2; exit 1");
        assert!(!probe(&docker));
        let (control, command) = detect_linux_docker(&docker, Some(&systemctl));
        assert_eq!(control, Control::None);
        assert_eq!(command, None);
        assert_eq!(detect_linux_docker(&docker, None), (Control::None, None));
        for tool in [&docker, &systemctl] {
            let _ = std::fs::remove_dir_all(tool.parent().unwrap());
        }
    }

    #[cfg(unix)]
    #[test]
    fn detection_reads_units_from_systemctl_output() {
        let docker = fake_tool("docker-units", "docker", "exit 1");
        let script = r#"
case "$*" in
  "--user list-unit-files --no-legend docker.service") echo "docker.service enabled enabled" ;;
  "list-unit-files --no-legend docker.service") echo "docker.service enabled enabled" ;;
esac
exit 0"#;
        let systemctl = fake_tool("systemctl-units", "systemctl", script);
        assert_eq!(
            detect_linux_docker(&docker, Some(&systemctl)),
            (user("docker.service"), None)
        );
        let system_only = fake_tool(
            "systemctl-system",
            "systemctl",
            r#"[ "$1" = "--user" ] && exit 0; echo "docker.service enabled enabled""#,
        );
        assert_eq!(
            detect_linux_docker(&docker, Some(&system_only)),
            (Control::None, Some("sudo systemctl start docker".to_string()))
        );
        for tool in [&docker, &systemctl, &system_only] {
            let _ = std::fs::remove_dir_all(tool.parent().unwrap());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn real_detection_with_a_failing_docker_neither_panics_nor_hangs() {
        let docker = fake_tool("docker-real", "docker", "exit 1");
        let started = Instant::now();
        assert!(!probe(&docker));
        let _ = detect_control(Engine::Docker, &docker);
        assert!(started.elapsed() < Duration::from_secs(20));
        let _ = std::fs::remove_dir_all(docker.parent().unwrap());
    }

    fn ctr(id: &str, name: &str, image: &str, state: ContainerState, host_port: Option<u16>) -> Container {
        Container {
            engine: Engine::Docker,
            id: id.to_string(),
            name: name.to_string(),
            image: image.to_string(),
            state,
            status_text: if state == ContainerState::Running { "Up 2 hours" } else { "Exited (0)" }.to_string(),
            ports: host_port
                .map(|p| vec![Port { host: p, container: 5432, protocol: "tcp".to_string() }])
                .unwrap_or_default(),
            project: None,
            service: None,
            working_dir: None,
        }
    }

    fn resolvable() -> Vec<Container> {
        let mut api = ctr("a1b2c3d4e5f6", "shop-api-1", "shop/api:dev", ContainerState::Running, Some(8080));
        api.project = Some("shop".to_string());
        api.service = Some("api".to_string());
        let mut db = ctr("a1ffee001122", "shop-db-1", "postgres:16", ContainerState::Running, Some(5433));
        db.project = Some("shop".to_string());
        db.service = Some("db".to_string());
        let old_db = ctr("0099aabbccdd", "legacy-db", "postgres:12", ContainerState::Exited, None);
        let cache = ctr("fedcba987654", "cache", "redis:7-alpine", ContainerState::Running, Some(6379));
        vec![api, db, old_db, cache]
    }

    fn resolved_name(query: &str) -> String {
        resolve_container(&resolvable(), query).map(|c| c.name).unwrap_or_else(|e| format!("ERR {e}"))
    }

    #[test]
    fn resolves_by_id_prefix_and_name() {
        assert_eq!(resolved_name("a1b2c3d4e5f6"), "shop-api-1");
        assert_eq!(resolved_name("A1B2C3D4E5F6"), "shop-api-1");
        assert_eq!(resolved_name("fedc"), "cache");
        assert_eq!(resolved_name("legacy-db"), "legacy-db");
        assert_eq!(resolved_name("LEGACY-DB"), "legacy-db");
        assert_eq!(resolved_name("a1ff"), "shop-db-1");
        // Under four characters a prefix is not tried, and keywords only read names and the like.
        assert!(resolved_name("a1").starts_with("ERR No container matches"));
    }

    #[test]
    fn a_shared_id_prefix_is_not_an_id_match() {
        let list = vec![
            ctr("abcd11112222", "one", "img", ContainerState::Running, None),
            ctr("abcd33334444", "two", "img", ContainerState::Running, None),
        ];
        let err = resolve_container(&list, "abcd").unwrap_err();
        assert!(err.starts_with("No container matches"), "{err}");
    }

    #[test]
    fn an_exact_name_beats_an_id_prefix() {
        let list = vec![
            ctr("cafe00001111", "web", "img", ContainerState::Running, None),
            ctr("1234567890ab", "cafe", "img", ContainerState::Running, None),
        ];
        assert_eq!(resolve_container(&list, "cafe").unwrap().name, "cafe");
    }

    #[test]
    fn resolves_by_keywords_over_name_service_project_image_and_port() {
        assert_eq!(resolved_name("api"), "shop-api-1");
        assert_eq!(resolved_name("the api container"), "shop-api-1");
        assert_eq!(resolved_name("redis"), "cache");
        assert_eq!(resolved_name("shop db"), "shop-db-1");
        assert_eq!(resolved_name("6379"), "cache");
        assert_eq!(resolved_name(":8080"), "shop-api-1");
        assert_eq!(resolved_name("postgres, :5433"), "shop-db-1");
        assert_eq!(resolved_name("legacy"), "legacy-db");
    }

    #[test]
    fn a_container_port_matches_when_no_host_port_does() {
        // The test helper maps every published port to container port 5432.
        assert!(resolved_name("5432").starts_with("ERR 3 containers match"));
    }

    #[test]
    fn a_tie_prefers_the_lone_running_container() {
        // "db" matches shop-db-1 and legacy-db equally by name; only one is running.
        assert_eq!(resolved_name("db"), "shop-db-1");
    }

    #[test]
    fn a_tie_among_running_containers_lists_them() {
        let list = vec![
            ctr("111111111111", "web-1", "img", ContainerState::Running, None),
            ctr("222222222222", "web-2", "img", ContainerState::Running, None),
        ];
        let err = resolve_container(&list, "web").unwrap_err();
        assert!(err.starts_with("2 containers match"), "{err}");
        assert!(err.contains("web-1 (id 111111111111") && err.contains("web-2 (id 222222222222"));
    }

    #[test]
    fn a_tie_with_none_running_lists_them_with_their_status() {
        let list = vec![
            ctr("111111111111", "web-1", "img", ContainerState::Exited, None),
            ctr("222222222222", "web-2", "img", ContainerState::Exited, None),
        ];
        let err = resolve_container(&list, "web").unwrap_err();
        assert!(err.contains("Exited (0)"), "{err}");
    }

    #[test]
    fn an_ambiguous_exact_name_lists_the_matches() {
        let mut podman = ctr("333333333333", "web", "img", ContainerState::Running, None);
        podman.engine = Engine::Podman;
        let list = vec![ctr("111111111111", "web", "img", ContainerState::Running, None), podman];
        let err = resolve_container(&list, "web").unwrap_err();
        assert!(err.starts_with("2 containers match") && err.contains("podman"), "{err}");
    }

    #[test]
    fn every_keyword_must_match() {
        assert!(resolved_name("redis postgres").starts_with("ERR No container matches"));
        assert!(resolved_name("api postgres").starts_with("ERR No container matches"));
    }

    #[test]
    fn resolver_errors_never_repeat_the_query() {
        let secret = "hunter2-secret-token";
        for query in [secret.to_string(), format!("{secret} {secret}"), format!("postgres://u:{secret}@h/db")] {
            let err = resolve_container(&resolvable(), &query).unwrap_err();
            assert!(!err.contains(secret), "{err}");
        }
        let err = resolve_container(&[], secret).unwrap_err();
        assert!(!err.contains(secret) && err.contains("No containers"), "{err}");
        assert!(resolve_container(&resolvable(), "  ").unwrap_err().starts_with("Name a container"));
    }

    #[test]
    fn a_long_tie_is_capped() {
        let list: Vec<Container> = (0..11)
            .map(|i| ctr(&format!("{i:012}"), &format!("web-{i:02}"), "img", ContainerState::Exited, None))
            .collect();
        let err = resolve_container(&list, "web").unwrap_err();
        assert!(err.starts_with("11 containers match") && err.contains("and 3 more"), "{err}");
    }
}
