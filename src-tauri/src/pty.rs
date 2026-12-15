use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::lock::LockExt;
use crate::hook_client;
use crate::hooks::Hooks;
use crate::profiles;
use crate::pty_tail::{OutputTail, TAIL_BYTES};
use crate::settings::{self, SettingsState};

/// Per-session markers Claude Code sets in its own environment. User configuration such as
/// CLAUDE_CODE_USE_* or ANTHROPIC_* is deliberately left alone.
const INHERITED_SESSION_VARS: &[&str] = &[
    "AI_AGENT",
    "CLAUDECODE",
    "CLAUDE_CODE_BRIDGE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
    "CODEX_CI",
    "CODEX_SESSION_ID",
    "CODEX_THREAD_ID",
    "CODEX_TOOL_CALL_ID",
    "COPILOT_AGENT_SESSION_ID",
    "COPILOT_CLI",
];

/// Point the shipped hook script at the receiver (design section 3.3).
const HOOK_URL_VAR: &str = "BASHBOARD_HOOK_URL";
const HOOK_TOKEN_VAR: &str = "BASHBOARD_HOOK_TOKEN";

/// What to run in a new pty.
pub struct SpawnSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// Extra variables set after the built-in ones.
    pub env: Vec<(String, String)>,
}

/// The hook variables for a new shell; empty when the receiver is not running. The owner stamp
/// lets the hook refuse to post once this process is gone and its port is up for grabs, and
/// `announce_bb` (`terminal.announceBb`) is read at spawn, so a change reaches new panes only.
fn hook_env(url: Option<&str>, token: Option<&str>, announce_bb: bool) -> Vec<(String, String)> {
    static OWNER: OnceLock<String> = OnceLock::new();
    let (Some(url), Some(token)) = (url, token) else {
        return Vec::new();
    };
    let owner = OWNER.get_or_init(|| hook_client::owner_stamp(std::process::id()));
    let mut env = vec![
        (HOOK_URL_VAR.into(), url.into()),
        (HOOK_TOKEN_VAR.into(), token.into()),
        (hook_client::OWNER_VAR.into(), owner.clone()),
    ];
    if !announce_bb {
        env.push((hook_client::CONTEXT_VAR.into(), "0".into()));
    }
    env
}

/// `dir` followed by the inherited `PATH`; `dir` alone when there is none. Leaves the value
/// unchanged when `dir` is already the first entry, so a Bashboard launched from another
/// Bashboard's pane does not stack copies.
fn path_with(dir: &Path, inherited: Option<&OsStr>) -> OsString {
    let inherited = inherited.filter(|v| !v.is_empty());
    let Some(inherited) = inherited else { return dir.as_os_str().to_owned() };
    let dir_text = dir.to_string_lossy();
    let inherited_text = inherited.to_string_lossy();
    let first = inherited_text.split(crate::platform::PATH_LIST_SEP).next().unwrap_or("");
    if first.eq_ignore_ascii_case(&dir_text) {
        return inherited.to_owned();
    }
    let mut out = dir.as_os_str().to_owned();
    out.push(crate::platform::PATH_LIST_SEP.to_string());
    out.push(inherited);
    out
}

/// The `PATH` for a new shell: the folder holding `bb` first.
fn path_env() -> Vec<(String, String)> {
    let Some(dir) = crate::platform::bb_dir() else {
        return Vec::new();
    };
    let inherited = crate::child_process::var("PATH").map(std::ffi::OsString::from);
    match path_with(&dir, inherited.as_deref()).into_string() {
        Ok(path) => vec![("PATH".into(), path)],
        Err(_) => {
            eprintln!("pty: PATH is not valid Unicode, so bb will not be on the shell's PATH");
            Vec::new()
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PtyInfo {
    pub id: u32,
    pub pid: u32,
    pub started_at: u64,
}

struct Pane {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    pid: u32,
    started_at: u64,
    stream: Arc<Mutex<Stream>>,
    /// Columns and rows as last spawned or resized, for `bb term read` to model wrapping.
    size: (u16, u16),
}

type DataSink = Box<dyn FnMut(&[u8]) -> bool + Send>;
type ExitSink = Box<dyn FnOnce(u32) + Send>;

/// Where a pty's output goes. The sinks belong to whichever page last spawned or attached the
/// pty, and are dropped when that page goes away; the tail keeps filling either way, so a shell
/// never blocks on a full pipe while no page reads it.
struct Stream {
    tail: OutputTail,
    /// Every byte the pty has written, so a tail shorter than this has lost its start.
    written: u64,
    on_data: Option<DataSink>,
    on_exit: Option<ExitSink>,
}

#[derive(Default)]
struct Inner {
    panes: Mutex<HashMap<u32, Pane>>,
    next_id: AtomicU32,
}

/// Live ptys keyed by id, so one window can host many panes. Ids are assigned here and never
/// reused, because a page reload restarts the front end while older ptys may still be exiting.
#[derive(Clone, Default)]
pub struct Ptys {
    inner: Arc<Inner>,
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn build_command(spec: &SpawnSpec, id: u32) -> CommandBuilder {
    let mut cmd = CommandBuilder::new(&spec.program);
    cmd.args(&spec.args);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "bashboard");
    cmd.env("BASHBOARD_PANE_ID", id.to_string());
    // Keeps a login shell's profile from changing to the home directory, so the cwd sticks.
    cmd.env("CHERE_INVOKING", "1");
    // If this app was itself launched from a Claude Code session, `claude` run in its panes would
    // see these markers, treat itself as that session's child, and stop saving transcripts.
    for var in INHERITED_SESSION_VARS {
        cmd.env_remove(var);
    }
    // A Bashboard launched from another Bashboard's pane must not post to that one's receiver.
    cmd.env_remove(HOOK_URL_VAR);
    cmd.env_remove(HOOK_TOKEN_VAR);
    cmd.env_remove(hook_client::OWNER_VAR);
    cmd.env_remove(hook_client::CONTEXT_VAR);
    // `pnpm tauri:debug` sets this to open a DevTools port; any WebView2 app started from a pane
    // would open an unauthenticated one of its own.
    cmd.env_remove("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS");
    // Git Bash's login profile rebuilds PATH from ORIGINAL_PATH when it is set, which it is when
    // this app was launched from a Git Bash; the inherited copy would drop the PATH set below.
    cmd.env_remove("ORIGINAL_PATH");
    for (key, value) in crate::child_process::fixes() {
        match value {
            Some(v) => cmd.env(key, v),
            None => cmd.env_remove(key),
        }
    }
    for (key, value) in &spec.env {
        cmd.env(key, value);
    }
    match spec.cwd.as_ref().filter(|p| p.is_dir()) {
        Some(dir) => cmd.cwd(dir),
        None => {
            if let Some(home) = crate::platform::user_home() {
                cmd.cwd(home);
            }
        }
    }
    cmd
}

impl Ptys {
    /// Starts `spec` in a new pty and returns its id and start time. `on_data` receives output
    /// until it returns false or the pty closes; `on_exit` receives the exit code once the child
    /// has exited and the pane has been removed. `attach` can hand both to another receiver.
    pub fn spawn(
        &self,
        spec: SpawnSpec,
        cols: u16,
        rows: u16,
        on_data: impl FnMut(&[u8]) -> bool + Send + 'static,
        on_exit: impl FnOnce(u32) + Send + 'static,
    ) -> Result<(u32, u64), String> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let pair = native_pty_system().openpty(size(cols, rows)).map_err(|e| e.to_string())?;

        let mut child = pair.slave.spawn_command(build_command(&spec, id)).map_err(|e| e.to_string())?;
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let killer = child.clone_killer();
        let pid = child.process_id().unwrap_or(0);
        let started_at = now_ms();
        let stream = Arc::new(Mutex::new(Stream {
            tail: OutputTail::new(TAIL_BYTES),
            written: 0,
            on_data: Some(Box::new(on_data)),
            on_exit: Some(Box::new(on_exit)),
        }));
        // Registered before the exit watcher starts, so a shell that dies at once is still removed.
        self.inner.panes.lock_or_recover().insert(
            id,
            Pane {
                master: pair.master,
                writer,
                killer,
                pid,
                started_at,
                stream: Arc::clone(&stream),
                size: (cols, rows),
            },
        );

        let reading = Arc::clone(&stream);
        thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        // The sink runs under the lock so an attach cannot slip between the
                        // tail it replays and the next live chunk.
                        let mut s = reading.lock_or_recover();
                        s.tail.push(&buf[..n]);
                        s.written += n as u64;
                        if let Some(sink) = s.on_data.as_mut() {
                            // A sink that panics is dropped rather than ending this thread, so
                            // the tail keeps filling and a reattached page still gets output.
                            let keep = panic::catch_unwind(AssertUnwindSafe(|| sink(&buf[..n])));
                            if !keep.unwrap_or(false) {
                                s.on_data = None;
                            }
                        }
                    }
                }
            }
        });

        // ConPTY keeps the reader blocked after the shell exits until the master is dropped,
        // so exit is detected by waiting on the child, which then releases the master.
        let inner = Arc::clone(&self.inner);
        thread::spawn(move || {
            let code = child.wait().map(|s| s.exit_code()).unwrap_or(1);
            let pane = inner.panes.lock_or_recover().remove(&id);
            // Closing the pseudoconsole can block until output drains, so not under the lock.
            drop(pane);
            let on_exit = stream.lock_or_recover().on_exit.take();
            if let Some(on_exit) = on_exit {
                on_exit(code);
            }
        });

        Ok((id, started_at))
    }

    /// Hands a running pty to a new receiver, for a page that replaced the one that spawned it
    /// (docs/design/terminal.md section 3.1). `on_data` first gets the replay, always, even when
    /// empty, then live output. `started_at` must match, since ids restart with the process and
    /// a saved id from an earlier run could otherwise name a different shell.
    pub fn attach(
        &self,
        id: u32,
        started_at: u64,
        mut on_data: impl FnMut(&[u8]) -> bool + Send + 'static,
        on_exit: impl FnOnce(u32) + Send + 'static,
    ) -> Result<(), String> {
        let panes = self.inner.panes.lock_or_recover();
        let pane = panes.get(&id).filter(|p| p.started_at == started_at).ok_or("no such pty")?;
        let mut s = pane.stream.lock_or_recover();
        if !on_data(s.tail.replay()) {
            return Err("receiver closed".into());
        }
        s.on_data = Some(Box::new(on_data));
        s.on_exit = Some(Box::new(on_exit));
        Ok(())
    }

    pub fn write(&self, id: u32, data: &[u8]) -> Result<(), String> {
        let mut panes = self.inner.panes.lock_or_recover();
        let pane = panes.get_mut(&id).ok_or("no such pty")?;
        pane.writer.write_all(data).map_err(|e| e.to_string())
    }

    pub fn resize(&self, id: u32, cols: u16, rows: u16) -> Result<(), String> {
        let mut panes = self.inner.panes.lock_or_recover();
        let pane = panes.get_mut(&id).ok_or("no such pty")?;
        pane.master.resize(size(cols, rows)).map_err(|e| e.to_string())?;
        pane.size = (cols, rows);
        Ok(())
    }

    /// The pty's columns and rows, as last spawned or resized.
    pub fn size(&self, id: u32) -> Result<(u16, u16), String> {
        let panes = self.inner.panes.lock_or_recover();
        Ok(panes.get(&id).ok_or("no such pty")?.size)
    }

    pub fn kill(&self, id: u32) -> Result<(), String> {
        let mut panes = self.inner.panes.lock_or_recover();
        let pane = panes.get_mut(&id).ok_or("no such pty")?;
        // portable-pty's Windows killer reports an error when TerminateProcess succeeds, so the
        // result is meaningless; the exit waiter is what confirms the child is gone.
        let _ = pane.killer.kill();
        Ok(())
    }

    pub fn contains(&self, id: u32) -> bool {
        self.inner.panes.lock_or_recover().contains_key(&id)
    }

    /// The pty's recent raw output, as a reattaching page would replay it, for `bb term read`, and
    /// whether it is all the pty wrote, so it began on a blank screen.
    pub fn tail(&self, id: u32) -> Result<(Vec<u8>, bool), String> {
        let stream = {
            let panes = self.inner.panes.lock_or_recover();
            Arc::clone(&panes.get(&id).ok_or("no such pty")?.stream)
        };
        let s = stream.lock_or_recover();
        let replay = s.tail.replay();
        Ok((replay.to_vec(), replay.len() as u64 == s.written))
    }

    pub fn list(&self) -> Vec<PtyInfo> {
        let panes = self.inner.panes.lock_or_recover();
        let mut list: Vec<PtyInfo> = panes
            .iter()
            .map(|(&id, p)| PtyInfo { id, pid: p.pid, started_at: p.started_at })
            .collect();
        list.sort_by_key(|p| p.id);
        list
    }
}

/// How often the activity sweep samples the process table.
const ACTIVITY_SWEEP: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PtyActivity {
    pub id: u32,
    pub busy: bool,
}

pub struct ProcEntry {
    pub parent: Option<u32>,
    pub name: String,
}

pub type ProcNames = HashMap<u32, ProcEntry>;

/// Whether a process name is an interactive shell, one judged by its own children instead of
/// counting as a running job.
fn is_shell(name: &str) -> bool {
    if cfg!(windows) {
        name.eq_ignore_ascii_case("bash.exe")
    } else {
        matches!(name, "bash" | "zsh" | "fish")
    }
}

/// Whether the shell under `pty_pid` is running a foreground job. Git's launcher bash.exe
/// spawns the real usr\bin\bash.exe as its only child, so the launcher always "has a child";
/// descend through such shell-only chains and judge the deepest shell. A missing process is idle.
pub fn shell_busy(pty_pid: u32, procs: &ProcNames) -> bool {
    if !procs.contains_key(&pty_pid) {
        return false;
    }
    let children_of = |pid: u32| -> Vec<u32> {
        procs.iter().filter(|(_, p)| p.parent == Some(pid)).map(|(&c, _)| c).collect()
    };
    let mut current = pty_pid;
    // A visited set guards against pid reuse forming a parent cycle.
    let mut seen = HashSet::from([current]);
    loop {
        let kids = children_of(current);
        match kids.as_slice() {
            [only] if is_shell(&procs[only].name) && seen.insert(*only) => current = *only,
            _ => return !kids.is_empty(),
        }
    }
}

fn proc_names(sys: &mut System) -> ProcNames {
    // Threads are not jobs; on Linux sysinfo would otherwise list each as a process.
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().without_tasks());
    sys.processes()
        .iter()
        .map(|(pid, p)| {
            (
                pid.as_u32(),
                ProcEntry {
                    parent: p.parent().map(|pp| pp.as_u32()),
                    name: p.name().to_string_lossy().into_owned(),
                },
            )
        })
        .collect()
}

/// The id that groups every process of `pid`'s pane. On Windows it is the console host process
/// serving the ConPTY's console; on unix it is the session id, since portable-pty calls `setsid`
/// for each spawned shell and everything the pane starts inherits that session.
#[cfg(windows)]
pub(crate) fn console_host(pid: u32) -> Option<usize> {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_CONSOLE_HOST_PROCESS: u32 = 49;
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(h: isize, class: u32, out: *mut usize, len: u32, ret: *mut u32) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn CloseHandle(h: isize) -> i32;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle == 0 {
            return None;
        }
        let (mut host, mut len) = (0usize, 0u32);
        let status = NtQueryInformationProcess(handle, PROCESS_CONSOLE_HOST_PROCESS, &mut host, size_of::<usize>() as u32, &mut len);
        CloseHandle(handle);
        (status >= 0 && host != 0).then_some(host)
    }
}

#[cfg(unix)]
pub(crate) fn console_host(pid: u32) -> Option<usize> {
    let sid = unsafe { libc::getsid(pid as libc::pid_t) };
    (sid > 0).then_some(sid as usize)
}

#[cfg(not(any(windows, unix)))]
pub(crate) fn console_host(_pid: u32) -> Option<usize> {
    None
}

/// Whether an orphan counts as a running job. A nested interactive shell is itself an orphan,
/// so it is judged by its own children rather than by existing.
fn orphan_busy(pid: u32, procs: &ProcNames) -> bool {
    procs.get(&pid).is_some_and(|p| !is_shell(&p.name) || shell_busy(pid, procs))
}

struct Orphan {
    pid: u32,
    start: u64,
    host: usize,
    busy: bool,
}

/// Process table plus pane hosts already looked up, keyed by (pid, start time) so a reused pid
/// is looked up afresh.
pub struct ActivityProbe {
    sys: System,
    hosts: HashMap<(u32, u64), Option<usize>>,
}

impl Default for ActivityProbe {
    fn default() -> Self {
        Self { sys: crate::sys_info::system(), hosts: HashMap::new() }
    }
}

fn cached_host(hosts: &mut HashMap<(u32, u64), Option<usize>>, pid: u32, start: u64) -> Option<usize> {
    *hosts.entry((pid, start)).or_insert_with(|| console_host(pid))
}

impl ActivityProbe {
    /// MSYS exec leaves a foreground job such as `sleep` parented to a short-lived fork stub that
    /// has already exited, so the job is missing from the shell's subtree, and its Windows
    /// environment is trimmed so it cannot be tagged by variable either. Such an orphan still
    /// shares its pane's host. On unix a reparented job's new parent (init or a subreaper) is in
    /// the table, so an orphan there is a process whose parent is in another session; an ordinary
    /// child shares its parent's session and is skipped.
    fn orphans(&mut self, procs: &ProcNames, since: u64) -> Vec<Orphan> {
        let mut live = HashSet::new();
        let mut out = Vec::new();
        for (pid, p) in self.sys.processes() {
            let (pid, start) = (pid.as_u32(), p.start_time());
            let parent = p.parent().filter(|pp| procs.contains_key(&pp.as_u32()));
            if start < since || (parent.is_some() && !cfg!(unix)) {
                continue;
            }
            live.insert((pid, start));
            let Some(host) = cached_host(&mut self.hosts, pid, start) else { continue };
            if let Some(parent) = parent {
                let Some(parent_start) = self.sys.process(parent).map(|pp| pp.start_time()) else { continue };
                live.insert((parent.as_u32(), parent_start));
                if cached_host(&mut self.hosts, parent.as_u32(), parent_start) == Some(host) {
                    continue;
                }
            }
            out.push(Orphan { pid, start, host, busy: orphan_busy(pid, procs) });
        }
        self.hosts.retain(|k, _| live.contains(k));
        out
    }
}

/// A pane's spawn time as seconds comparable with process start times. Linux derives those from
/// boot time and clock ticks, which can land a second before the wall-clock spawn, so allow a
/// second of slack or a job started right after the pane is dropped.
pub(crate) fn spawned_secs(started_at_ms: u64) -> u64 {
    (started_at_ms / 1000).saturating_sub(1)
}

impl Ptys {
    /// One activity verdict per live pty, in id order.
    pub fn activity(&self, probe: &mut ActivityProbe) -> Vec<PtyActivity> {
        let list = self.list();
        if list.is_empty() {
            return Vec::new();
        }
        let procs = proc_names(&mut probe.sys);
        let since = list.iter().map(|p| spawned_secs(p.started_at)).min().unwrap_or(0);
        let orphans = probe.orphans(&procs, since);
        list.into_iter()
            .map(|p| {
                let busy = shell_busy(p.pid, &procs)
                    || (procs.contains_key(&p.pid)
                        && console_host(p.pid).is_some_and(|host| {
                            // The pane's own shell is an orphan too on unix (its parent is the app,
                            // in another session); shell_busy already judged it.
                            orphans.iter().any(|o| o.pid != p.pid && o.busy && o.host == host && o.start >= spawned_secs(p.started_at))
                        }));
                PtyActivity { id: p.id, busy }
            })
            .collect()
    }
}

/// A process name as `bb panes` shows it, without Windows' `.exe`.
fn job_label(name: &str) -> String {
    let cut = name.len().checked_sub(4).filter(|&i| name.get(i..).is_some_and(|e| e.eq_ignore_ascii_case(".exe")));
    cut.map_or(name, |i| &name[..i]).to_string()
}

/// The foreground job under the shell at `pty_pid`: the newest non-shell child of the deepest
/// shell in its shell-only chain (as `shell_busy` descends), else the newest of `orphans`, the
/// pane's jobs MSYS left without a parent. A job's own children are not the job, so a dev server
/// started by `pnpm` reads as `pnpm`'s process rather than a worker it spawned.
fn foreground_job(pty_pid: u32, procs: &ProcNames, start: &impl Fn(u32) -> u64, orphans: &[u32]) -> Option<String> {
    procs.get(&pty_pid)?;
    let children_of = |pid: u32| -> Vec<u32> {
        procs.iter().filter(|(_, p)| p.parent == Some(pid)).map(|(&c, _)| c).collect()
    };
    let mut current = pty_pid;
    let mut seen = HashSet::from([current]);
    let kids = loop {
        let kids = children_of(current);
        match kids.as_slice() {
            [only] if is_shell(&procs[only].name) && seen.insert(*only) => current = *only,
            _ => break kids,
        }
    };
    let newest = |pids: &mut dyn Iterator<Item = u32>| {
        pids.filter(|pid| procs.get(pid).is_some_and(|p| !is_shell(&p.name)))
            .max_by_key(|&pid| (start(pid), pid))
            .map(|pid| job_label(&procs[&pid].name))
    };
    newest(&mut kids.into_iter()).or_else(|| newest(&mut orphans.iter().copied()))
}

impl Ptys {
    /// The foreground job's process name per live pty that runs one, for `bb panes`. Reads the
    /// whole process table, so it runs on the caller's thread and belongs off the main one.
    pub fn jobs(&self) -> HashMap<u32, String> {
        let list = self.list();
        if list.is_empty() {
            return HashMap::new();
        }
        let mut probe = ActivityProbe::default();
        let procs = proc_names(&mut probe.sys);
        let since = list.iter().map(|p| spawned_secs(p.started_at)).min().unwrap_or(0);
        let orphans = probe.orphans(&procs, since);
        let sys = &probe.sys;
        let start = |pid: u32| sys.process(sysinfo::Pid::from_u32(pid)).map_or(0, |p| p.start_time());
        list.into_iter()
            .filter_map(|p| {
                let host = console_host(p.pid);
                let mine: Vec<u32> = orphans
                    .iter()
                    .filter(|o| o.pid != p.pid && host.is_some_and(|h| o.host == h) && o.start >= spawned_secs(p.started_at))
                    .map(|o| o.pid)
                    .collect();
                foreground_job(p.pid, &procs, &start, &mine).map(|job| (p.id, job))
            })
            .collect()
    }
}

/// Sweeps every 2 seconds and emits `pty://activity` whenever the verdicts differ from the
/// last emission.
pub fn init_activity(app: &AppHandle) {
    let ptys = app.state::<Ptys>().inner().clone();
    let app = app.clone();
    thread::spawn(move || {
        let mut probe = ActivityProbe::default();
        let mut last: Option<Vec<PtyActivity>> = None;
        loop {
            thread::sleep(ACTIVITY_SWEEP);
            let list = ptys.activity(&mut probe);
            if last.as_ref() != Some(&list) {
                let _ = app.emit("pty://activity", &list);
                last = Some(list);
            }
        }
    });
}

/// First existing directory among the requested cwd, the configured starting directory, and the
/// user profile.
fn resolve_cwd(requested: Option<String>, starting_directory: &str) -> Option<PathBuf> {
    let candidates = [
        requested.map(PathBuf::from),
        Some(starting_directory).filter(|s| !s.is_empty()).map(|s| PathBuf::from(settings::expand_env(s))),
        crate::platform::user_home(),
    ];
    candidates.into_iter().flatten().find(|p| p.is_dir())
}

/// cmd has no hook that runs before each prompt, so its prompt itself reports the working
/// directory (OSC 9;9), kept in front of the user's own PROMPT.
fn cmd_prompt(inherited: Option<&str>) -> String {
    let rest = inherited.filter(|s| !s.is_empty()).unwrap_or("$P$G");
    format!("$e]9;9;$P$e\\{rest}")
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Spawned {
    pub id: u32,
    /// Epoch ms; with `id`, what `pty_attach` checks.
    pub started_at: u64,
    /// The profile id actually started, after fallbacks.
    pub profile: String,
    /// The profile that was asked for, when it is not installed and `profile` replaced it.
    pub fallback_from: Option<String>,
    /// The folder the shell started in. A shell without the OSC 7 lines (zsh, by default) never
    /// reports one, and the pane would otherwise have no folder to open Files or Git at.
    pub cwd: Option<String>,
}

/// A non-empty `command` runs in place of the resolved profile's program and arguments; an empty
/// one is an error.
fn spawn_spec(
    command: Option<Vec<String>>,
    resolved: &profiles::ShellProfile,
    env: Vec<(String, String)>,
    cwd: Option<PathBuf>,
) -> Result<SpawnSpec, String> {
    let mut env = env;
    let (program, args) = match command {
        Some(mut command) => {
            if command.is_empty() {
                return Err("command must not be empty".into());
            }
            let program = command.remove(0);
            (program, command)
        }
        None => {
            let mut args = resolved.args.clone();
            if resolved.id == profiles::CMD {
                env.push(("PROMPT".into(), cmd_prompt(std::env::var("PROMPT").ok().as_deref())));
            } else if resolved.id == profiles::PWSH || resolved.id == profiles::POWERSHELL {
                args.extend(crate::powershell_prompt::launch_args());
            }
            (resolved.path.clone(), args)
        }
    };
    Ok(SpawnSpec { program, args, cwd, env })
}

#[tauri::command]
pub fn pty_spawn(
    state: State<'_, Ptys>,
    settings: State<'_, SettingsState>,
    hooks: State<'_, Hooks>,
    cols: u16,
    rows: u16,
    cwd: Option<String>,
    profile: Option<String>,
    command: Option<Vec<String>>,
    on_data: Channel<InvokeResponseBody>,
    on_exit: Channel<u32>,
) -> Result<Spawned, String> {
    let current = settings.current();
    let shell = current.shell;
    // A command was never asked to be a shell profile, so it reports the default and no fallback.
    let requested = if command.is_some() { None } else { profile.as_deref() };
    let resolved = profiles::resolve(requested, &shell);
    let fallback_from = profiles::fallback_from(requested, &shell.default_profile, &resolved.id);
    let mut env = hook_env(hooks.url(), hooks.token(), current.terminal.announce_bb);
    env.extend(path_env());
    let spec = spawn_spec(command, &resolved, env, resolve_cwd(cwd, &shell.starting_directory))?;
    let cwd = spec.cwd.as_ref().map(|p| p.to_string_lossy().into_owned());
    let (id, started_at) = state.spawn(
        spec,
        cols,
        rows,
        move |bytes| on_data.send(InvokeResponseBody::Raw(bytes.to_vec())).is_ok(),
        move |code| {
            let _ = on_exit.send(code);
        },
    )?;
    Ok(Spawned { id, started_at, profile: resolved.id, fallback_from, cwd })
}

#[tauri::command]
pub fn pty_attach(
    state: State<'_, Ptys>,
    id: u32,
    started_at: u64,
    on_data: Channel<InvokeResponseBody>,
    on_exit: Channel<u32>,
) -> Result<(), String> {
    state.attach(
        id,
        started_at,
        move |bytes| on_data.send(InvokeResponseBody::Raw(bytes.to_vec())).is_ok(),
        move |code| {
            let _ = on_exit.send(code);
        },
    )
}

#[tauri::command]
pub fn pty_write(state: State<'_, Ptys>, id: u32, data: String) -> Result<(), String> {
    log_input(&data);
    state.write(id, data.as_bytes())
}

#[tauri::command]
pub fn pty_resize(state: State<'_, Ptys>, id: u32, cols: u16, rows: u16) -> Result<(), String> {
    state.resize(id, cols, rows)
}

#[tauri::command]
pub fn pty_kill(state: State<'_, Ptys>, id: u32) -> Result<(), String> {
    state.kill(id)
}

#[tauri::command]
pub fn pty_list(state: State<'_, Ptys>) -> Vec<PtyInfo> {
    state.list()
}

/// Appends every keystroke sent to a pty, escaped, to the file named by BASHBOARD_KEYLOG.
/// Used to verify which key combinations actually reach the shell.
fn log_input(data: &str) {
    let Ok(path) = std::env::var("BASHBOARD_KEYLOG") else { return };
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{}", data.escape_debug());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    // Generous because a Git Bash login shell starts slowly while the rest of `cargo test` runs
    // in parallel; a deadline only costs time when a test is already failing.
    const TIMEOUT: Duration = Duration::from_secs(30);
    const BASH: &str = if cfg!(windows) { "bash.exe" } else { "bash" };
    const DEFAULT_SHELL: &str = crate::settings::DEFAULT_GIT_BASH_PATH;

    fn shell() -> Option<String> {
        let path = std::env::var("BASHBOARD_SHELL").unwrap_or_else(|_| DEFAULT_SHELL.into());
        if PathBuf::from(&path).is_file() {
            Some(path)
        } else {
            println!("skipping: no shell at {path}");
            None
        }
    }

    fn spec(program: &str, args: &[&str], cwd: Option<PathBuf>) -> SpawnSpec {
        SpawnSpec {
            program: program.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            cwd,
            env: Vec::new(),
        }
    }

    /// Drops CSI and OSC escape sequences, which ConPTY interleaves with program output.
    fn strip_ansi(s: &str) -> String {
        let mut out = String::new();
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '\x1b' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    struct Run {
        id: u32,
        started_at: u64,
        output: Arc<Mutex<Vec<u8>>>,
        exit: mpsc::Receiver<u32>,
    }

    impl Run {
        fn text(&self) -> String {
            strip_ansi(&String::from_utf8_lossy(&self.output.lock_or_recover()))
        }

        fn wait_exit(&self) -> u32 {
            match self.exit.recv_timeout(TIMEOUT) {
                Ok(code) => code,
                Err(_) => panic!("pty did not exit in time; output so far: {:?}", self.text()),
            }
        }

        /// The reader may still be draining after exit fires, so poll for the expected text.
        fn wait_for(&self, needle: &str) -> String {
            let deadline = Instant::now() + TIMEOUT;
            loop {
                let text = self.text();
                if text.contains(needle) || Instant::now() > deadline {
                    return text;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    }

    fn start(ptys: &Ptys, spec: SpawnSpec) -> Run {
        let output = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&output);
        let (tx, exit) = mpsc::channel();
        let (dsr_tx, dsr_rx) = mpsc::channel::<()>();
        let (id, started_at) = ptys
            .spawn(
                spec,
                200,
                24,
                move |b| {
                    if b.windows(4).any(|w| w == b"\x1b[6n") {
                        let _ = dsr_tx.send(());
                    }
                    sink.lock_or_recover().extend_from_slice(b);
                    true
                },
                move |code| {
                    let _ = tx.send(code);
                },
            )
            .expect("spawn failed");
        // portable-pty opens ConPTY with PSEUDOCONSOLE_INHERIT_CURSOR, so ConPTY asks for the
        // cursor position and starts the child only once answered; xterm.js does this in the app.
        let responder = ptys.clone();
        thread::spawn(move || {
            while dsr_rx.recv().is_ok() {
                let _ = responder.write(id, b"\x1b[1;1R");
            }
        });
        Run { id, started_at, output, exit }
    }

    #[test]
    fn attach_replays_then_takes_over_live_output_and_exit() {
        let Some(sh) = shell() else { return };
        let ptys = Ptys::default();
        let run = start(&ptys, spec(&sh, &["-c", "echo before; read x; echo after-$x"], None));
        assert!(run.wait_for("before").contains("before"));

        assert!(ptys.attach(run.id, run.started_at + 1, |_| true, |_| {}).is_err());

        let output = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let sink = Arc::clone(&output);
        let (tx, exit) = mpsc::channel();
        ptys.attach(
            run.id,
            run.started_at,
            move |b| {
                sink.lock_or_recover().push(b.to_vec());
                true
            },
            move |code| {
                let _ = tx.send(code);
            },
        )
        .expect("attach failed");
        let replay = String::from_utf8_lossy(&output.lock_or_recover()[0]).to_string();
        assert!(strip_ansi(&replay).contains("before"), "replay was {replay:?}");

        ptys.write(run.id, b"x\r").unwrap();
        assert_eq!(exit.recv_timeout(TIMEOUT).expect("no exit after attach"), 0);
        let deadline = Instant::now() + TIMEOUT;
        let live = loop {
            let live = strip_ansi(&String::from_utf8_lossy(&output.lock_or_recover()[1..].concat()));
            if live.contains("after-x") || Instant::now() > deadline {
                break live;
            }
            thread::sleep(Duration::from_millis(20));
        };
        assert!(live.contains("after-x"), "live output was {live:?}");
        // The first receiver was replaced, so it saw neither the answer nor the exit.
        assert!(!run.text().contains("after-x"));
        assert!(run.exit.try_recv().is_err());
    }

    #[test]
    fn echo_runs_and_exits_cleanly() {
        let Some(sh) = shell() else { return };
        let ptys = Ptys::default();
        let run = start(&ptys, spec(&sh, &["-c", "echo hi"], None));
        assert_eq!(run.wait_exit(), 0);
        let text = run.wait_for("hi");
        assert!(text.contains("hi"), "output was {text:?}");
        assert!(ptys.list().iter().all(|p| p.id != run.id));
    }

    #[test]
    fn sets_terminal_env() {
        let Some(sh) = shell() else { return };
        let ptys = Ptys::default();
        let script = r#"echo "$TERM_PROGRAM:$BASHBOARD_PANE_ID:$BASHBOARD_HOOK_URL:$BASHBOARD_HOOK_TOKEN""#;
        let mut with_hooks = spec(&sh, &["-c", script], None);
        with_hooks.env = hook_env(Some("http://127.0.0.1:5"), Some("tok"), true);
        let run = start(&ptys, with_hooks);
        assert_eq!(run.wait_exit(), 0);
        let expected = format!("bashboard:{}:http://127.0.0.1:5:tok", run.id);
        let text = run.wait_for(&expected);
        assert!(text.contains(&expected), "output was {text:?}");
    }

    #[test]
    fn hook_env_only_when_receiver_runs() {
        let get = |cmd: &CommandBuilder, var| cmd.get_env(var).and_then(|v| v.to_str()).map(str::to_owned);
        let mut with = spec("bash", &[], None);
        with.env = hook_env(Some("http://127.0.0.1:5"), Some("tok"), true);
        let cmd = build_command(&with, 1);
        assert_eq!(get(&cmd, HOOK_URL_VAR).as_deref(), Some("http://127.0.0.1:5"));
        assert_eq!(get(&cmd, HOOK_TOKEN_VAR).as_deref(), Some("tok"));
        let owner = get(&cmd, hook_client::OWNER_VAR).expect("an owner stamp");
        assert!(owner.starts_with(&format!("{}:", std::process::id())), "{owner}");
        assert_eq!(get(&cmd, hook_client::CONTEXT_VAR), None);

        assert!(hook_env(None, None, true).is_empty());
        assert!(hook_env(Some("http://127.0.0.1:5"), None, false).is_empty());
        let cmd = build_command(&spec("bash", &[], None), 1);
        assert_eq!(get(&cmd, HOOK_URL_VAR), None);
        assert_eq!(get(&cmd, HOOK_TOKEN_VAR), None);
        assert_eq!(get(&cmd, hook_client::OWNER_VAR), None);
    }

    #[test]
    fn agent_context_off_only_when_announce_bb_is_off() {
        let get = |cmd: &CommandBuilder, var| cmd.get_env(var).and_then(|v| v.to_str()).map(str::to_owned);
        let mut off = spec("bash", &[], None);
        off.env = hook_env(Some("http://127.0.0.1:5"), Some("tok"), false);
        assert_eq!(get(&build_command(&off, 1), hook_client::CONTEXT_VAR).as_deref(), Some("0"));
        let mut on = spec("bash", &[], None);
        on.env = hook_env(Some("http://127.0.0.1:5"), Some("tok"), true);
        assert_eq!(get(&build_command(&on, 1), hook_client::CONTEXT_VAR), None);
    }

    #[test]
    fn strips_inherited_hook_and_debug_vars() {
        // Bites when the tests run in a pane of a `pnpm tauri:debug` window, which has them all.
        let get = |cmd: &CommandBuilder, var| cmd.get_env(var).and_then(|v| v.to_str()).map(str::to_owned);
        let cmd = build_command(&spec("bash", &[], None), 1);
        for var in [hook_client::OWNER_VAR, hook_client::CONTEXT_VAR, "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"] {
            assert_eq!(get(&cmd, var), None, "{var}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn path_with_prepends_once() {
        let dir = Path::new(r"C:\Apps\Bashboard");
        let with = |v: Option<&str>| path_with(dir, v.map(OsStr::new)).to_string_lossy().into_owned();
        assert_eq!(with(None), r"C:\Apps\Bashboard");
        assert_eq!(with(Some("")), r"C:\Apps\Bashboard");
        assert_eq!(with(Some(r"C:\Windows;C:\Bin")), r"C:\Apps\Bashboard;C:\Windows;C:\Bin");
        let already = r"c:\apps\BASHBOARD;C:\Windows";
        assert_eq!(with(Some(already)), already);
        // Present but not first still gets the folder in front.
        assert_eq!(
            with(Some(r"C:\Windows;C:\Apps\Bashboard")),
            r"C:\Apps\Bashboard;C:\Windows;C:\Apps\Bashboard"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn path_with_prepends_once() {
        let dir = Path::new("/Applications/Bashboard.app/Contents/MacOS");
        let with = |v: Option<&str>| path_with(dir, v.map(OsStr::new)).to_string_lossy().into_owned();
        assert_eq!(with(None), "/Applications/Bashboard.app/Contents/MacOS");
        assert_eq!(
            with(Some("/usr/bin:/bin")),
            "/Applications/Bashboard.app/Contents/MacOS:/usr/bin:/bin"
        );
        let already = "/Applications/Bashboard.app/Contents/MacOS:/usr/bin";
        assert_eq!(with(Some(already)), already);
    }

    #[test]
    fn path_env_replaces_the_single_path_variable() {
        let env = path_env();
        let dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        assert_eq!(env.len(), 1);
        let mut with = spec("bash", &[], None);
        with.env = env;
        let cmd = build_command(&with, 1);
        let path = cmd.get_env("PATH").and_then(|v| v.to_str()).unwrap().to_owned();
        assert!(path.to_lowercase().starts_with(&dir.to_string_lossy().to_lowercase()), "{path}");
        let path_like = cmd.iter_full_env_as_str().filter(|(k, _)| k.eq_ignore_ascii_case("PATH")).count();
        assert_eq!(path_like, 1);
    }

    #[test]
    fn shell_sees_exe_folder_on_path() {
        let Some(sh) = shell() else { return };
        let ptys = Ptys::default();
        let mut s = spec(&sh, &["--login", "-c", r#"echo "PATHIS:$(cygpath -wp "$PATH")""#], None);
        s.env = path_env();
        let run = start(&ptys, s);
        assert_eq!(run.wait_exit(), 0);
        let dir = std::env::current_exe().unwrap().parent().unwrap().to_string_lossy().to_lowercase();
        let text = run.wait_for("PATHIS:").to_lowercase();
        let after = text.split("pathis:").nth(1).unwrap_or("").to_owned();
        assert!(after.contains(&dir), "output was {text:?}");
    }

    #[test]
    fn contains_tracks_live_ptys() {
        let Some(sh) = shell() else { return };
        let ptys = Ptys::default();
        assert!(!ptys.contains(99));
        let run = start(&ptys, spec(&sh, &["-c", "sleep 30"], None));
        assert!(ptys.contains(run.id));
        ptys.kill(run.id).unwrap();
        run.wait_exit();
        assert!(!ptys.contains(run.id));
    }

    #[test]
    fn keeps_the_size_and_whether_the_tail_is_whole() {
        let Some(sh) = shell() else { return };
        let ptys = Ptys::default();
        let run = start(&ptys, spec(&sh, &["-c", "echo ready; sleep 30"], None));
        assert_eq!(ptys.size(run.id), Ok((200, 24)));
        ptys.resize(run.id, 20, 30).unwrap();
        assert_eq!(ptys.size(run.id), Ok((20, 30)));
        run.wait_for("ready");
        let (bytes, whole) = ptys.tail(run.id).unwrap();
        assert!(whole && !bytes.is_empty());
        ptys.kill(run.id).unwrap();
        run.wait_exit();
        assert!(ptys.size(run.id).is_err());
    }

    #[test]
    fn strips_inherited_session_vars() {
        let cmd = build_command(&spec("bash", &[], None), 1);
        assert!(cmd.get_env("CLAUDECODE").is_none());
        for var in ["CODEX_THREAD_ID", "CODEX_SESSION_ID", "CODEX_TOOL_CALL_ID", "CODEX_CI", "COPILOT_CLI", "COPILOT_AGENT_SESSION_ID"] {
            assert!(cmd.get_env(var).is_none(), "{var} should be stripped");
        }
        assert!(cmd.get_env("ORIGINAL_PATH").is_none());
        assert_eq!(cmd.get_env("BASHBOARD_PANE_ID").and_then(|v| v.to_str()), Some("1"));
    }

    #[test]
    fn login_shell_starts_in_requested_cwd() {
        let Some(sh) = shell() else { return };
        let leaf = format!("bashboard-pty-test-{}-{}", std::process::id(), now_ms());
        let dir = std::env::temp_dir().join(&leaf);
        std::fs::create_dir_all(&dir).unwrap();
        let ptys = Ptys::default();
        // --login runs the profile, which is what would otherwise change to the home directory.
        let run = start(&ptys, spec(&sh, &["--login", "-c", "pwd -W"], Some(dir.clone())));
        let code = run.wait_exit();
        // Match on the unique leaf only: CI runners' temp dir is an 8.3 short path
        // (RUNNER~1), which bash reports as given and canonicalize would expand.
        let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_lowercase();
        let want = format!("/{}", leaf.to_lowercase());
        let deadline = Instant::now() + TIMEOUT;
        let mut got = norm(&run.text());
        while !got.contains(&want) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
            got = norm(&run.text());
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(code, 0);
        assert!(got.contains(&want), "wanted {want:?} in {got:?}");
    }

    fn profile_for_test(id: &str) -> profiles::ShellProfile {
        profiles::ShellProfile { id: id.into(), path: "shell.exe".into(), args: vec!["-l".into()], name: id.into(), integration: false }
    }

    #[test]
    fn command_replaces_profile_program_and_args() {
        let resolved = profile_for_test(profiles::CMD);
        let command = vec!["docker".to_string(), "exec".into(), "-it".into()];
        let spec = spawn_spec(Some(command), &resolved, Vec::new(), None).unwrap();
        assert_eq!(spec.program, "docker");
        assert_eq!(spec.args, vec!["exec", "-it"]);
        assert!(spec.env.iter().all(|(k, _)| k != "PROMPT"));

        let spec = spawn_spec(None, &resolved, Vec::new(), None).unwrap();
        assert_eq!(spec.program, "shell.exe");
        assert!(spec.env.iter().any(|(k, _)| k == "PROMPT"));
    }

    #[test]
    fn powershell_profiles_start_with_the_prompt_wrapper() {
        for id in [profiles::PWSH, profiles::POWERSHELL] {
            let spec = spawn_spec(None, &profile_for_test(id), Vec::new(), None).unwrap();
            assert_eq!(&spec.args[..3], ["-l", "-NoExit", "-EncodedCommand"]);
            let command = vec!["pwsh.exe".to_string(), "-NoProfile".into()];
            let spec = spawn_spec(Some(command), &profile_for_test(id), Vec::new(), None).unwrap();
            assert_eq!(spec.args, vec!["-NoProfile"]);
        }
        let spec = spawn_spec(None, &profile_for_test(profiles::GIT_BASH), Vec::new(), None).unwrap();
        assert_eq!(spec.args, vec!["-l"]);
    }

    #[test]
    fn empty_command_is_rejected() {
        let resolved = profile_for_test(profiles::GIT_BASH);
        assert!(spawn_spec(Some(Vec::new()), &resolved, Vec::new(), None).is_err());
    }

    /// `program` running `echo hi` in its own syntax: `cmd /c` or `sh -c`.
    fn echo_hi(program: &str) -> Vec<String> {
        let flag = if cfg!(windows) { "/c" } else { "-c" };
        vec![program.into(), flag.into(), "echo hi".into()]
    }

    #[test]
    fn command_runs_in_place_of_the_profile() {
        let ptys = Ptys::default();
        let spec = spawn_spec(
            Some(echo_hi(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" })),
            &profile_for_test(profiles::GIT_BASH),
            Vec::new(),
            None,
        )
        .unwrap();
        let run = start(&ptys, spec);
        assert_eq!(run.wait_exit(), 0);
        let text = run.wait_for("hi");
        assert!(text.contains("hi"), "output was {text:?}");
    }

    #[test]
    fn bare_command_name_resolves_through_path() {
        let ptys = Ptys::default();
        let spec = spawn_spec(
            Some(echo_hi(if cfg!(windows) { "cmd" } else { "sh" })),
            &profile_for_test(profiles::GIT_BASH),
            Vec::new(),
            None,
        )
        .unwrap();
        let run = start(&ptys, spec);
        assert_eq!(run.wait_exit(), 0);
        let text = run.wait_for("hi");
        assert!(text.contains("hi"), "output was {text:?}");
    }

    fn proc(parent: Option<u32>, name: &str) -> ProcEntry {
        ProcEntry { parent, name: name.into() }
    }

    #[test]
    fn foreground_job_is_the_deepest_shells_newest_child() {
        let starts: HashMap<u32, u64> = HashMap::from([(3, 10), (4, 20), (5, 30), (6, 40)]);
        let start = |pid: u32| starts.get(&pid).copied().unwrap_or(0);
        let mut procs: ProcNames = HashMap::from([(1, proc(Some(0), BASH)), (2, proc(Some(1), BASH))]);
        assert_eq!(foreground_job(1, &procs, &start, &[]), None);
        procs.insert(3, proc(Some(2), "PING.EXE"));
        assert_eq!(foreground_job(1, &procs, &start, &[]).as_deref(), Some("PING"));
        procs.insert(4, proc(Some(2), "node.exe"));
        assert_eq!(foreground_job(1, &procs, &start, &[]).as_deref(), Some("node"));
        // A job's own child is not the job.
        procs.insert(5, proc(Some(4), "esbuild.exe"));
        assert_eq!(foreground_job(1, &procs, &start, &[]).as_deref(), Some("node"));
        // A missing pane process has no job.
        assert_eq!(foreground_job(9, &procs, &start, &[]), None);
    }

    #[test]
    fn foreground_job_falls_back_to_the_panes_orphans() {
        let start = |pid: u32| u64::from(pid);
        let procs: ProcNames = HashMap::from([
            (1, proc(Some(0), BASH)),
            (7, proc(Some(99), "sleep.exe")),
            (8, proc(Some(99), BASH)),
            (9, proc(Some(99), "vim")),
        ]);
        assert_eq!(foreground_job(1, &procs, &start, &[7]).as_deref(), Some("sleep"));
        // Shells among the orphans are not jobs; the newest job wins.
        assert_eq!(foreground_job(1, &procs, &start, &[7, 8, 9]).as_deref(), Some("vim"));
        assert_eq!(foreground_job(1, &procs, &start, &[8]), None);
    }

    #[test]
    fn launcher_chain_with_idle_shell_is_idle() {
        let procs: ProcNames = HashMap::from([
            (1, proc(Some(0), BASH)),
            (2, proc(Some(1), BASH)),
        ]);
        assert!(!shell_busy(1, &procs));
    }

    #[test]
    fn orphaned_nested_shell_is_judged_by_its_children() {
        let mut procs: ProcNames = HashMap::from([(7, proc(Some(99), BASH))]);
        assert!(!orphan_busy(7, &procs));
        procs.insert(8, proc(Some(7), "node.exe"));
        assert!(orphan_busy(7, &procs));
    }

    #[test]
    fn orphaned_job_is_busy() {
        let procs: ProcNames = HashMap::from([(7, proc(Some(99), "sleep.exe"))]);
        assert!(orphan_busy(7, &procs));
        assert!(!orphan_busy(8, &procs));
    }

    #[test]
    fn launcher_chain_with_running_job_is_busy() {
        let procs: ProcNames = HashMap::from([
            (1, proc(Some(0), BASH)),
            (2, proc(Some(1), BASH)),
            (3, proc(Some(2), "sleep.exe")),
        ]);
        assert!(shell_busy(1, &procs));
    }

    #[test]
    fn plain_shell_idle_and_busy() {
        let mut procs: ProcNames = HashMap::from([(1, proc(Some(0), BASH))]);
        assert!(!shell_busy(1, &procs));
        procs.insert(2, proc(Some(1), "node.exe"));
        assert!(shell_busy(1, &procs));
    }

    #[test]
    fn shell_with_several_children_is_busy_even_if_one_is_bash() {
        let procs: ProcNames = HashMap::from([
            (1, proc(Some(0), BASH)),
            (2, proc(Some(1), BASH)),
            (3, proc(Some(1), "sleep.exe")),
        ]);
        assert!(shell_busy(1, &procs));
    }

    #[test]
    fn lone_bash_child_is_descended_into() {
        let procs: ProcNames = HashMap::from([
            (1, proc(Some(0), BASH)),
            (2, proc(Some(1), BASH)),
            (3, proc(Some(2), BASH)),
            (4, proc(Some(3), "git.exe")),
        ]);
        assert!(shell_busy(1, &procs));
    }

    #[test]
    fn cmd_prompt_reports_cwd_and_keeps_inherited_prompt() {
        assert_eq!(cmd_prompt(None), "$e]9;9;$P$e\\$P$G");
        assert_eq!(cmd_prompt(Some("")), "$e]9;9;$P$e\\$P$G");
        assert_eq!(cmd_prompt(Some("$T $P$_$G")), "$e]9;9;$P$e\\$T $P$_$G");
    }

    #[test]
    fn pwsh_and_cmd_are_busy_only_with_children() {
        for shell in ["pwsh.exe", "cmd.exe"] {
            let mut procs: ProcNames = HashMap::from([(1, proc(Some(0), shell))]);
            assert!(!shell_busy(1, &procs), "{shell} idle");
            procs.insert(2, proc(Some(1), "node.exe"));
            assert!(shell_busy(1, &procs), "{shell} running a job");
            // bash started from pwsh or cmd is a nested shell, judged by its own children.
            procs.insert(2, proc(Some(1), BASH));
            assert!(!shell_busy(1, &procs), "{shell} with idle nested bash");
            procs.insert(3, proc(Some(2), "sleep.exe"));
            assert!(shell_busy(1, &procs), "{shell} with busy nested bash");
        }
    }

    #[test]
    fn missing_process_is_idle() {
        let procs: ProcNames = HashMap::from([(5, proc(Some(0), "explorer.exe"))]);
        assert!(!shell_busy(1, &procs));
    }

    #[test]
    fn parent_cycle_terminates() {
        let procs: ProcNames = HashMap::from([
            (1, proc(Some(2), BASH)),
            (2, proc(Some(1), BASH)),
        ]);
        let _ = shell_busy(1, &procs);
    }

    #[test]
    fn activity_reports_busy_then_idle_around_a_job() {
        let Some(sh) = shell() else { return };
        let ptys = Ptys::default();
        let run = start(&ptys, spec(&sh, &["--login", "-i"], None));
        let mut activity = ActivityProbe::default();
        let text = || run.text();
        let mut probe = || ptys.activity(&mut activity).iter().find(|a| a.id == run.id).map(|a| a.busy);
        // Every wait here is on a state rather than a duration, so a loaded machine only makes it
        // longer; but a shell starved of CPU has been seen to take 40 seconds to run one line, so
        // the deadline is far past TIMEOUT. A miss reports what the probe last saw and the pane.
        const PATIENCE: Duration = Duration::from_secs(120);
        fn until(probe: &mut impl FnMut() -> Option<bool>, want: bool, what: &str, pane: &dyn Fn() -> String) {
            let (begin, mut samples, mut slowest) = (Instant::now(), 0, Duration::ZERO);
            let mut seen = None;
            while begin.elapsed() < PATIENCE {
                let at = Instant::now();
                seen = probe();
                (samples, slowest) = (samples + 1, slowest.max(at.elapsed()));
                if seen == Some(want) {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
            panic!("{what}: last probe {seen:?} of {samples}, slowest {slowest:?}; pane {:?}", pane());
        }
        // A user's prompt hooks (starship, __git_ps1, cygpath) spawn children while each prompt
        // renders, which correctly reads as busy and races the samples below; swap in a prompt
        // that spawns nothing. A shell that is still starting can drop typed input, so resend
        // until the marker shows (spaced out, since a starved shell runs every resend, late); it
        // is computed so the echoed command line cannot match it.
        let ready = |cmd: &[u8], marker: &str| {
            let deadline = Instant::now() + PATIENCE;
            while !run.text().contains(marker) {
                assert!(
                    Instant::now() < deadline,
                    "no {marker:?} in {:?}",
                    run.text()
                );
                ptys.write(run.id, cmd).unwrap();
                let resend = Instant::now() + Duration::from_secs(3);
                while !run.text().contains(marker) && Instant::now() < resend {
                    thread::sleep(Duration::from_millis(20));
                }
            }
        };
        // INNER is set but not exported, so only the outer shell has it: the nested shell's marker
        // below cannot be produced by the outer shell if `bash --norc` is slow to start.
        ready(
            b"trap - DEBUG; PS0=; PROMPT_COMMAND=; PS1='$ '; INNER=1; echo outer-ready-$((6*7))\r",
            "outer-ready-42",
        );
        until(&mut probe, false, "shell never went idle", &text);
        ptys.write(run.id, b"sleep 2\r").unwrap();
        until(&mut probe, true, "never reported busy", &text);
        until(&mut probe, false, "never returned to idle", &text);

        // A nested shell sitting at its prompt is idle; a job inside it is busy. The prompt
        // settings above are not exported, so the nested shell's default prompt spawns nothing.
        ptys.write(run.id, b"bash --norc\r").unwrap();
        ready(b"echo nested-ready-${INNER:-yes}\r", "nested-ready-yes");
        for _ in 0..5 {
            assert_eq!(probe(), Some(false), "idle nested shell reported busy");
            thread::sleep(Duration::from_millis(100));
        }
        ptys.write(run.id, b"sleep 2\r").unwrap();
        until(&mut probe, true, "job in nested shell never reported busy", &text);
        until(&mut probe, false, "nested shell never returned to idle", &text);
        ptys.kill(run.id).unwrap();
        run.wait_exit();
    }

    #[cfg(windows)]
    #[test]
    fn only_bash_exe_is_a_shell_on_windows() {
        assert!(is_shell("bash.exe"));
        assert!(is_shell("BASH.EXE"));
        for name in ["bash", "zsh", "fish", "pwsh.exe", "cmd.exe", "sleep.exe"] {
            assert!(!is_shell(name), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn bash_zsh_and_fish_are_shells_on_unix() {
        for name in ["bash", "zsh", "fish"] {
            assert!(is_shell(name), "{name}");
        }
        for name in ["bash.exe", "Bash", "sh", "dash", "bashful", "sleep"] {
            assert!(!is_shell(name), "{name}");
        }
    }

    /// Kills the pane and the reparented job even when an assertion fails first.
    #[cfg(unix)]
    struct Cleanup {
        ptys: Ptys,
        pane: u32,
        job: libc::pid_t,
    }

    #[cfg(unix)]
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = self.ptys.kill(self.pane);
            if self.job > 0 {
                unsafe { libc::kill(self.job, libc::SIGKILL) };
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn reparented_job_in_the_pane_session_keeps_it_busy() {
        let ptys = Ptys::default();
        // The subshell exits at once, reparenting the sleep to init or a subreaper, while the
        // pane's sh waits in the `read` builtin with no children. Plain sh is not a name
        // is_shell accepts, so it also checks that the pane's own process never counts as its
        // own orphan.
        let run = start(&ptys, spec("/bin/sh", &["-c", "(sleep 30 & echo job-$! >&2); read line"], None));
        let mut cleanup = Cleanup { ptys: ptys.clone(), pane: run.id, job: 0 };
        let deadline = Instant::now() + Duration::from_secs(5);
        let job: u32 = loop {
            let text = run.text();
            // A digit run counts only once a non-digit follows it, so a pid is never read half
            // written.
            let rest = text.split_once("job-").map_or("", |(_, rest)| rest);
            let digits = rest.trim_start_matches(|c: char| c.is_ascii_digit());
            if let Ok(job) = rest[..rest.len() - digits.len()].parse() {
                if !digits.is_empty() {
                    break job;
                }
            }
            assert!(Instant::now() < deadline, "no job pid in {text:?}");
            thread::sleep(Duration::from_millis(20));
        };
        cleanup.job = job as libc::pid_t;

        let pane_pid = ptys.list()[0].pid;
        let snapshot = || proc_names(&mut crate::sys_info::system());
        let busy_within = |probe: &mut ActivityProbe, want: bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if ptys.activity(probe).iter().find(|a| a.id == run.id).map(|a| a.busy) == Some(want) {
                    return true;
                }
                if Instant::now() > deadline {
                    return false;
                }
                thread::sleep(Duration::from_millis(100));
            }
        };

        // Only the orphan path can report this pane busy: the shell has no children, and the
        // job is parented to something outside the pane.
        let procs = snapshot();
        assert!(!shell_busy(pane_pid, &procs), "pane shell should have no children");
        assert_ne!(procs[&job].parent, Some(pane_pid), "sleep should be reparented away from the pane shell");

        let mut probe = ActivityProbe::default();
        assert!(busy_within(&mut probe, true), "pane with a reparented job never reported busy");
        assert!(!shell_busy(pane_pid, &snapshot()), "pane shell gained a child during the check");

        unsafe { libc::kill(job as libc::pid_t, libc::SIGKILL) };
        cleanup.job = 0;
        assert!(busy_within(&mut probe, false), "pane never went idle after the job died");

        ptys.kill(run.id).unwrap();
        run.wait_exit();
    }

    #[test]
    fn list_kill_and_distinct_ids() {
        let Some(sh) = shell() else { return };
        let ptys = Ptys::default();
        let a = start(&ptys, spec(&sh, &["-c", "sleep 30"], None));
        let b = start(&ptys, spec(&sh, &["-c", "sleep 30"], None));
        assert!(b.id > a.id);

        let list = ptys.list();
        let info = list.iter().find(|p| p.id == a.id).expect("pane a listed");
        assert_ne!(info.pid, 0);
        assert_ne!(info.started_at, 0);
        assert!(list.iter().any(|p| p.id == b.id));

        ptys.kill(a.id).unwrap();
        a.wait_exit();
        assert!(ptys.list().iter().all(|p| p.id != a.id));
        ptys.kill(b.id).unwrap();
        b.wait_exit();
        assert!(ptys.list().is_empty());
    }
}
