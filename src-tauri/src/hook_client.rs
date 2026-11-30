//! `bb hook <agent> [event]`, the agent side of the hook receiver (docs/design/sessions.md
//! section 3.3). Agents run it on every hook event: it forwards the event's JSON from standard
//! input to `POST /hook` and, on `SessionStart`, prints a short note about `bb` for the agent's
//! context. Shared by the app (which reads
//! the version marker of an installed copy) and `bb` (which includes this file by path), so it
//! depends on nothing in the crate. The version stamps the whole `bb` binary, so a change to
//! `bb statusline` (statusline_client.rs) bumps it too.

use std::io::{self, Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Bump on every change to the hook's behavior: the app only replaces an installed copy whose
/// version is lower than its own.
pub const HOOK_VERSION: u32 = 6;
pub const VERSION_PREFIX: &str = "bashboard-hook-version:";

/// The installer finds the version by scanning an installed binary's bytes for this marker, so
/// it must survive linking; `#[used]` and `--version` reading it both keep it.
#[used]
static VERSION_MARKER: [u8; 25] = *b"bashboard-hook-version:6;";

/// The receiver's `MAX_BODY` too, so it rejects anything larger. Claude Code's `Stop` and
/// `SubagentStop` carry the final message whole, which can run well past 64 KiB, and a cut body is
/// not JSON, so the event would be lost.
pub const MAX_BODY: usize = 1024 * 1024;
/// An agent waits on every hook call, so a stalled stdin must not hold it for long.
pub const READ_DEADLINE: Duration = Duration::from_secs(2);
const USAGE: &str = "usage: bb hook <claude|codex|copilot> [event] | bb hook --version";

/// The posting half, supplied by `bb`: the hook URL, extra headers, and the body. It ignores
/// every error.
pub type Post<'a> = &'a dyn Fn(&str, &[(&str, &str)], &[u8]);

/// The installed hook's file name.
pub fn binary_name() -> String {
    format!("bashboard-hook{}", std::env::consts::EXE_SUFFIX)
}

/// The hook version embedded in a binary's bytes, if any.
pub fn version_in(bytes: &[u8]) -> Option<u32> {
    let prefix = VERSION_PREFIX.as_bytes();
    let start = bytes.windows(prefix.len()).position(|w| w == prefix)? + prefix.len();
    let rest = &bytes[start..];
    let end = rest.iter().position(|&b| b == b';')?;
    let digits = &rest[..end];
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

fn marker() -> &'static str {
    std::str::from_utf8(&VERSION_MARKER).unwrap_or_default()
}

/// Runs the hook and returns the exit code, which is always 0: a failing hook would surface as
/// an error in the agent, and Bashboard being away is not one.
pub fn run(args: &[String], post: Post) -> u8 {
    let (agent, event) = match args {
        [flag] if flag == "--version" => {
            println!("{}", marker());
            return 0;
        }
        [agent] => (agent.as_str(), None),
        [agent, event] => (agent.as_str(), Some(event.as_str())),
        _ => {
            eprintln!("{USAGE}");
            return 0;
        }
    };
    let url = std::env::var("BASHBOARD_HOOK_URL").unwrap_or_default();
    if url.is_empty() || !issuer_alive() {
        return 0;
    }
    let body = read_bounded(io::stdin(), READ_DEADLINE, MAX_BODY);
    // Before any network work, so a failed POST can never cost the agent its reply.
    let enabled = std::env::var(CONTEXT_VAR).map_or(true, |v| v != "0");
    let name = event.map(str::to_owned).or_else(|| event_name(&body));
    if let Some(text) = reply(agent, name.as_deref(), enabled) {
        let mut out = io::stdout();
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    }
    if let Some(path) = std::env::var_os("BASHBOARD_HOOK_LOG").filter(|p| !p.is_empty()) {
        log(&path, agent, &body);
    }
    // The receiver answers 400 to an empty body, so skipping it spares the agent a connect wait.
    if body.trim_ascii().is_empty() {
        return 0;
    }
    let token = std::env::var("BASHBOARD_HOOK_TOKEN").unwrap_or_default();
    let pane = std::env::var("BASHBOARD_PANE_ID").unwrap_or_default();
    let mut headers = vec![
        ("X-Bashboard-Token", token.as_str()),
        ("X-Bashboard-Pane", pane.as_str()),
        ("X-Bashboard-Agent", agent),
    ];
    if let Some(event) = event {
        headers.push(("X-Bashboard-Event", event));
    }
    post(&url, &headers, &body);
    0
}

/// Added to an agent's context at `SessionStart`. ASCII only, since PowerShell may re-encode
/// Copilot's stdout, and worded as facts: agents treat orders arriving through a hook as a
/// possible prompt injection.
pub const SESSION_CONTEXT: &str = "This session is running in a Bashboard terminal pane, so the \
`bb` command can drive the Bashboard app: `bb term --tab -- <command>` runs a long-lived command \
(dev server, test watcher) in its own tab, `bb browse <port or localhost URL>` shows a local page \
such as that dev server, `bb edit <path>:<line>` opens a file in the editor, \
`<command> | bb scratch` shows output in a scratch pad, `bb pr size` checks the branch size before \
committing, and `bb ci wait` / `bb ci log` follow CI after a push. Run `bb help` for every command.";

/// `0` in a pane's environment turns the `SessionStart` context off (`terminal.announceBb`).
pub const CONTEXT_VAR: &str = "BASHBOARD_AGENT_CONTEXT";

/// `<pid>:<start>` of the app process that issued the pane's hook URL and token.
pub const OWNER_VAR: &str = "BASHBOARD_HOOK_OWNER";

/// What the agent reads from the hook's standard output: the `SessionStart` context, in each
/// agent's shape, and nothing on every other event. Codex's PermissionRequest and Copilot's
/// permissionRequest read stdout as an allow or deny decision, and Codex's Stop rejects plain
/// text, so None must print nothing at all.
fn reply(agent: &str, event: Option<&str>, enabled: bool) -> Option<String> {
    if !enabled || event != Some("SessionStart") {
        return None;
    }
    let value = match agent {
        "claude" | "codex" => serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": SESSION_CONTEXT,
            }
        }),
        "copilot" => serde_json::json!({ "additionalContext": SESSION_CONTEXT }),
        _ => return None,
    };
    Some(format!("{value}\n"))
}

/// The payload's `hook_event_name`, which all three agents send; the installed commands pass no
/// event argument.
fn event_name(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body.trim_ascii()).ok()?;
    Some(value.get("hook_event_name")?.as_str()?.to_owned())
}

/// `<pid>:<start>` for `pid`, with an empty start where the OS's start time cannot be read.
pub fn owner_stamp(pid: u32) -> String {
    match process_start(pid) {
        Some(start) => format!("{pid}:{start}"),
        None => format!("{pid}:"),
    }
}

/// Whether the app that issued this pane's hook URL is still running. The receiver's port is
/// ephemeral, so once that app exits, any local process (another user's included) can bind it,
/// and a detached child that kept the pane's environment (an editor first launched from a pane,
/// a nohup job) would post prompts and tool output to it.
pub fn issuer_alive() -> bool {
    owner_alive(&std::env::var(OWNER_VAR).unwrap_or_default())
}

/// A missing or malformed stamp counts as stale, so environments from a Bashboard that predates
/// the stamp are refused too.
fn owner_alive(stamp: &str) -> bool {
    let Some((pid, start)) = stamp.split_once(':') else {
        return false;
    };
    let Ok(pid) = pid.parse::<u32>() else {
        return false;
    };
    if start.is_empty() {
        return true;
    }
    start.parse::<u64>().is_ok_and(|start| process_start(pid) == Some(start))
}

/// A running process's start time in an OS-specific unit that only has to match itself; None
/// when the process is gone, a zombie, or unreadable.
#[cfg(windows)]
fn process_start(pid: u32) -> Option<u64> {
    // isize, as pty.rs declares the same imports; differing signatures draw a lint.
    type Handle = isize;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn GetProcessTimes(h: Handle, create: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn GetExitCodeProcess(h: Handle, code: *mut u32) -> i32;
        fn CloseHandle(h: Handle) -> i32;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: plain Win32 calls on a handle this function owns and closes; FILETIME is two
    // little-endian u32s, which a u64 out-parameter holds exactly.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return None;
        }
        let (mut create, mut exit, mut kernel, mut user, mut code) = (0u64, 0u64, 0u64, 0u64, 0u32);
        // An exited process stays openable while anyone holds a handle to it.
        let ok = GetProcessTimes(h, &mut create, &mut exit, &mut kernel, &mut user) != 0
            && GetExitCodeProcess(h, &mut code) != 0
            && code == STILL_ACTIVE;
        CloseHandle(h);
        ok.then_some(create)
    }
}

/// Boot-relative clock ticks, field 22 of `/proc/<pid>/stat`.
#[cfg(target_os = "linux")]
fn process_start(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name in field 2 may hold spaces and parentheses, so count from its last `)`.
    let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_whitespace();
    if fields.next()? == "Z" {
        return None;
    }
    fields.nth(18)?.parse().ok()
}

/// Microseconds since the epoch, from `proc_pidinfo`.
#[cfg(target_os = "macos")]
fn process_start(pid: u32) -> Option<u64> {
    const SZOMB: u32 = 5;
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is a properly sized, writable proc_bsdinfo.
    let n = unsafe {
        libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size)
    };
    if n != size || info.pbi_status == SZOMB {
        return None;
    }
    Some(info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn process_start(_pid: u32) -> Option<u64> {
    None
}

/// Reads up to `max` bytes, stopping at EOF, at the deadline, or once the bytes so far are one
/// complete JSON object or array. The last is what returns promptly when an agent writes its
/// payload but leaves stdin open. The reader thread is never joined: it may stay blocked on a
/// read until the process exits.
pub fn read_bounded<R: Read + Send + 'static>(mut reader: R, deadline: Duration, max: usize) -> Vec<u8> {
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(chunk[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let end = Instant::now() + deadline;
    let mut buf = Vec::new();
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(chunk) => {
                buf.extend_from_slice(&chunk);
                if buf.len() >= max {
                    buf.truncate(max);
                    break;
                }
                if is_complete_json(&buf) {
                    break;
                }
            }
            // Disconnected is EOF; Timeout is the deadline.
            Err(_) => break,
        }
    }
    buf
}

/// Only an object or array counts: a bare number like `12` parses while more digits may follow.
fn is_complete_json(buf: &[u8]) -> bool {
    let trimmed = buf.trim_ascii();
    matches!(trimmed.first(), Some(b'{' | b'['))
        && serde_json::from_slice::<serde::de::IgnoredAny>(trimmed).is_ok()
}

/// Appends in the format the shell hook used: a header line, the body, a newline.
fn log(path: &std::ffi::OsStr, agent: &str, body: &[u8]) {
    let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let mut entry = format!("--- {} agent={agent}\n", utc_now()).into_bytes();
    entry.extend_from_slice(body);
    entry.push(b'\n');
    let _ = file.write_all(&entry);
}

fn utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    utc_iso(secs)
}

/// Formats Unix seconds as `YYYY-MM-DDTHH:MM:SSZ`, using the days-to-civil-date algorithm from
/// Howard Hinnant's date library.
fn utc_iso(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Yields its bytes once, then blocks forever, like an agent that never closes stdin.
    struct OpenPipe(Option<Vec<u8>>);

    impl Read for OpenPipe {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.take() {
                Some(bytes) => {
                    buf[..bytes.len()].copy_from_slice(&bytes);
                    Ok(bytes.len())
                }
                None => loop {
                    std::thread::park();
                },
            }
        }
    }

    #[test]
    fn marker_matches_constants() {
        assert_eq!(marker(), format!("{VERSION_PREFIX}{HOOK_VERSION};"));
        assert_eq!(version_in(&VERSION_MARKER), Some(HOOK_VERSION));
    }

    #[test]
    fn version_parsing() {
        assert_eq!(version_in(b"junk\0bashboard-hook-version:12;more"), Some(12));
        assert_eq!(version_in(b"no marker here"), None);
        assert_eq!(version_in(b"bashboard-hook-version:;"), None);
        assert_eq!(version_in(b"bashboard-hook-version:3x;"), None);
        assert_eq!(version_in(b"bashboard-hook-version:3"), None);
    }

    #[test]
    fn binary_name_has_platform_suffix() {
        let name = binary_name();
        assert!(name.starts_with("bashboard-hook"));
        assert_eq!(name.ends_with(".exe"), cfg!(windows));
    }

    #[test]
    fn reads_to_eof() {
        let body = read_bounded(io::Cursor::new(b"partial {".to_vec()), READ_DEADLINE, MAX_BODY);
        assert_eq!(body, b"partial {");
    }

    #[test]
    fn stops_at_the_byte_cap() {
        let body = read_bounded(io::repeat(b' '), READ_DEADLINE, 100);
        assert_eq!(body.len(), 100);
    }

    #[test]
    fn returns_early_on_a_complete_object() {
        let start = Instant::now();
        let body = read_bounded(
            OpenPipe(Some(b"{\"a\":[1,2]}\n".to_vec())),
            Duration::from_secs(10),
            MAX_BODY,
        );
        assert_eq!(body, b"{\"a\":[1,2]}\n");
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn stops_at_the_deadline() {
        let start = Instant::now();
        let body = read_bounded(OpenPipe(None), Duration::from_millis(200), MAX_BODY);
        assert!(body.is_empty());
        let took = start.elapsed();
        assert!(took >= Duration::from_millis(200) && took < Duration::from_secs(2));
    }

    #[test]
    fn complete_json_detection() {
        assert!(is_complete_json(b" {\"a\":1}\r\n"));
        assert!(is_complete_json(b"[1]"));
        assert!(!is_complete_json(b"{\"a\":"));
        assert!(!is_complete_json(b"12"));
        assert!(!is_complete_json(b""));
    }

    fn parsed(agent: &str) -> serde_json::Value {
        let text = reply(agent, Some("SessionStart"), true).expect("a SessionStart reply");
        assert!(text.ends_with('\n') && text.trim_end().lines().count() == 1, "{text:?}");
        serde_json::from_str(&text).expect("one JSON object")
    }

    #[test]
    fn session_start_reply_shapes() {
        for agent in ["claude", "codex"] {
            let value = parsed(agent);
            let out = &value["hookSpecificOutput"];
            assert_eq!(out["hookEventName"], "SessionStart", "{agent}");
            assert_eq!(out["additionalContext"], SESSION_CONTEXT, "{agent}");
            assert_eq!(value.as_object().map(|o| o.len()), Some(1), "{agent}");
        }
        let value = parsed("copilot");
        assert_eq!(value["additionalContext"], SESSION_CONTEXT);
        assert_eq!(value.as_object().map(|o| o.len()), Some(1));
    }

    #[test]
    fn other_events_and_off_get_no_reply() {
        for agent in ["claude", "codex", "copilot"] {
            for event in [None, Some("Stop"), Some("PermissionRequest"), Some("Notification"), Some("Interrupt"), Some("sessionStart")] {
                assert_eq!(reply(agent, event, true), None, "{agent} {event:?}");
            }
            assert_eq!(reply(agent, Some("SessionStart"), false), None, "{agent}");
        }
        assert_eq!(reply("gemini", Some("SessionStart"), true), None);
    }

    #[test]
    fn event_name_from_payload() {
        assert_eq!(event_name(b" {\"hook_event_name\":\"SessionStart\",\"source\":\"startup\"}\n").as_deref(), Some("SessionStart"));
        assert_eq!(event_name(b"not json"), None);
        assert_eq!(event_name(b"[\"hook_event_name\"]"), None);
        assert_eq!(event_name(b"{\"session_id\":\"x\"}"), None);
        assert_eq!(event_name(b"{\"hook_event_name\":3}"), None);
        assert_eq!(event_name(b""), None);
    }

    #[test]
    fn context_is_short_ascii() {
        assert!(SESSION_CONTEXT.is_ascii());
        assert!(SESSION_CONTEXT.len() < 1000);
    }

    #[test]
    fn this_process_is_its_own_live_owner() {
        let stamp = owner_stamp(std::process::id());
        let (_, start) = stamp.split_once(':').unwrap();
        assert_eq!(start.is_empty(), !cfg!(any(windows, target_os = "linux", target_os = "macos")));
        assert!(owner_alive(&stamp));
    }

    #[test]
    fn stale_or_malformed_owners_are_refused() {
        let pid = std::process::id();
        let start: u64 = owner_stamp(pid).split_once(':').unwrap().1.parse().unwrap_or(0);
        assert!(!owner_alive(&format!("{pid}:{}", start + 1)));
        assert!(!owner_alive(""));
        assert!(!owner_alive("12"));
        assert!(!owner_alive("x:1"));
        assert!(!owner_alive(&format!("{pid}:soon")));
        // No process has this id on any of the supported systems.
        assert!(!owner_alive(&format!("{}:1", u32::MAX - 1)));
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn exited_process_is_not_alive() {
        // The child blocks on its piped stdin, so it is still running when stamped; a child that
        // exits on its own can beat the stamp and leave an empty start, which counts as alive.
        let program = if cfg!(windows) { "cmd" } else { "cat" };
        let mut child = std::process::Command::new(program)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let stamp = owner_stamp(pid);
        assert!(!stamp.ends_with(':'), "a running child has a start time: {stamp}");
        assert!(owner_alive(&stamp));
        child.kill().unwrap();
        // The Child keeps a handle open on Windows, and on Unix the zombie stays until reaped.
        child.wait().unwrap();
        assert!(!owner_alive(&stamp));
        assert_eq!(process_start(pid), None);
    }

    #[test]
    fn iso_time() {
        assert_eq!(utc_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_iso(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc_iso(1_794_484_805), "2026-11-12T12:00:05Z");
    }
}
