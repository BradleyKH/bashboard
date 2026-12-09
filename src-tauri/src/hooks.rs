//! Loopback hook receiver (design sections 3.3 and 3.4): hooks from every supported agent
//! (Claude Code, Codex, Copilot) post their JSON payload here, tagged by the
//! `X-Bashboard-Agent` header, and the latest status per session is kept as an overlay on the
//! roster. Each agent's events map to a status through its own table in `status_for`. The
//! same receiver takes `POST /cli` from the `bb` pane CLI (design section 3.13) and emits the
//! resolved command as `cli://command`, `POST /ci` for `bb ci` (docs/design/ship.md section
//! 3.23), `POST /size` for `bb pr size` (docs/design/git.md section 3.25), `POST /worktree` for
//! `bb worktree new` (docs/design/git.md section 3.27), `POST /db` for `bb db`
//! (docs/design/database.md section 3.36), and `POST /pane` for `bb panes` and `bb term read` and
//! `send` and the other pane ops (docs/design/app.md section 3.37), each of which it answers from a thread of its own, and `POST /usage` for `bb statusline` (docs/design/sessions.md section
//! 3.28). The overlay also keeps each session's
//! `transcript_path`, which the transcript reader uses to find the session's JSONL file.

mod http;

use std::{
    collections::{HashMap, HashSet},
    net::TcpListener,
    panic::{self, AssertUnwindSafe},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tiny_http::Method;

use self::http::Request;
use crate::lock::LockExt;
use crate::usage::{self, UsageWindow};
use crate::{agents::AgentId, ci, cli, db_route, hook_client, pane_route, pty::Ptys, roster, size_route, transcript, worktree_route};

const MAX_BODY: usize = hook_client::MAX_BODY;
const MAX_CLI_BODY: usize = 1024 * 1024;
const MAX_CI_BODY: usize = 64 * 1024;
/// `/db` carries a SQL script for `bb db query`, and `/pane` the text `bb term send -` read from
/// standard input; either can be long.
const MAX_DB_BODY: usize = 1024 * 1024;
/// Connections read at once; past this a new one is answered 503, so stalled clients cannot
/// pile up threads.
const MAX_CONNECTIONS: usize = 32;
/// Time a client gets to send its whole request, head and body.
const READ_DEADLINE: Duration = Duration::from_secs(10);
/// Longest waiting reason kept, in characters.
const MAX_WAITING_MESSAGE: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookStatus {
    Busy,
    Idle,
    Waiting,
    /// The turn ended with background work still running that will wake the session again
    /// (docs/design/sessions.md section 3.30); `HookOverlay::background` lists it.
    Background,
}

/// One running background task a Claude Code `Stop` listed in `background_tasks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundTask {
    /// The task id; for a subagent, also its transcript's `agent-<id>.jsonl` name.
    pub id: String,
    /// `subagent`, `workflow`, `teammate`, and so on.
    pub kind: String,
    pub description: String,
}

/// Background shells and monitors are left out: a dev server or a log watch runs on purpose for
/// as long as the session does, so counting them would keep a session from ever reading as done.
const IGNORED_TASK_KINDS: [&str; 2] = ["shell", "monitor"];
/// Statuses a task in `background_tasks` can end in; any other counts as still running.
const ENDED_TASK_STATUSES: [&str; 5] = ["completed", "failed", "killed", "stopped", "cancelled"];

fn background_tasks(json: &serde_json::Value) -> Vec<BackgroundTask> {
    let Some(tasks) = json.get("background_tasks").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let text = |t: &serde_json::Value, k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    tasks
        .iter()
        .filter(|t| !IGNORED_TASK_KINDS.contains(&text(t, "type").as_str()))
        .filter(|t| !ENDED_TASK_STATUSES.contains(&text(t, "status").as_str()))
        .map(|t| BackgroundTask { id: text(t, "id"), kind: text(t, "type"), description: text(t, "description") })
        .filter(|t| !t.id.is_empty())
        .collect()
}

/// What hooks have said about one session. Times are receive times in epoch ms; `last_at` is
/// the newest event of any kind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookOverlay {
    pub status: Option<(HookStatus, u64)>,
    pub pane_id: Option<u32>,
    pub last_at: u64,
    /// The blocking notification's text while the status is `Waiting`.
    pub waiting_message: Option<String>,
    /// The newest `transcript_path` any event carried.
    pub transcript_path: Option<String>,
    /// The newest `permission_mode` any event carried, which restore passes back to `--resume`.
    pub permission_mode: Option<String>,
    /// The agent the newest event came from.
    pub agent: AgentId,
    /// The newest `cwd` any event carried. With `first_at`, enough for the roster to build a
    /// session for an agent that writes no session file.
    pub cwd: Option<String>,
    /// Receive time of the entry's first event.
    pub first_at: u64,
    /// The background tasks the last `Stop` left running, while the status is `Background`.
    pub background: Vec<BackgroundTask>,
}

/// One accepted hook post, as emitted on `sessions://hook`. `transcript_path` and
/// `permission_mode` are kept on the overlay but not serialized; the front end reads the mode from
/// the roster instead. The tool fields only feed a Codex waiting reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEvent {
    pub session_id: String,
    pub hook_event_name: String,
    pub cwd: Option<String>,
    pub message: Option<String>,
    pub notification_type: Option<String>,
    pub pane_id: Option<u32>,
    pub at: u64,
    pub agent: AgentId,
    #[serde(skip_serializing)]
    pub transcript_path: Option<String>,
    #[serde(skip_serializing)]
    pub permission_mode: Option<String>,
    #[serde(skip_serializing)]
    pub tool_name: Option<String>,
    /// `tool_input.description`.
    #[serde(skip_serializing)]
    pub tool_description: Option<String>,
    /// A Claude Code `Stop`'s running `background_tasks`, less shells and monitors.
    #[serde(skip_serializing)]
    pub background_tasks: Vec<BackgroundTask>,
    /// The subagent a `SubagentStart` or `SubagentStop` is about.
    #[serde(skip_serializing)]
    pub agent_id: Option<String>,
}

#[derive(Default)]
pub struct Hooks {
    /// URL and token; unset when the server could not bind.
    endpoint: OnceLock<(String, String)>,
    overlay: Mutex<HashMap<String, HookOverlay>>,
}

/// How long an entry for a session the roster does not list is kept, since a hook can arrive
/// before its session file.
const ORPHAN_TTL_MS: u64 = 60_000;

impl Hooks {
    pub fn url(&self) -> Option<&str> {
        self.endpoint.get().map(|(url, _)| url.as_str())
    }

    pub fn token(&self) -> Option<&str> {
        self.endpoint.get().map(|(_, token)| token.as_str())
    }

    pub fn overlay(&self) -> HashMap<String, HookOverlay> {
        self.overlay.lock_or_recover().clone()
    }

    pub fn prune(&self, live: &HashSet<&str>, now: u64) {
        prune(&mut self.overlay.lock_or_recover(), live, now);
    }
}

fn prune(overlay: &mut HashMap<String, HookOverlay>, live: &HashSet<&str>, now: u64) {
    overlay.retain(|id, o| live.contains(id.as_str()) || now.saturating_sub(o.last_at) < ORPHAN_TTL_MS);
}

pub fn init(app: &AppHandle) {
    let token = match new_token() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("hooks: no random token, receiver disabled: {e}");
            return;
        }
    };
    let listener = match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("hooks: could not bind receiver: {e}");
            return;
        }
    };
    let addr = match listener.local_addr() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("hooks: receiver has no address: {e}");
            return;
        }
    };
    let url = format!("http://127.0.0.1:{}", addr.port());
    let _ = app.state::<Hooks>().endpoint.set((url, token.clone()));

    let app = app.clone();
    let pane_app = app.clone();
    thread::spawn(move || {
        serve(
            listener,
            &token,
            |ev| {
                apply(&mut app.state::<Hooks>().overlay.lock_or_recover(), &ev);
                let _ = app.emit("sessions://hook", ev);
                roster::refresh(&app);
            },
            move |id| pane_app.state::<Ptys>().contains(id),
            |cmd| {
                let _ = app.emit("cli://command", cmd);
            },
            |req, body| {
                let app = app.clone();
                let pty_id = pane_of(&req);
                thread::spawn(move || {
                    let (code, json) = match route(&req) {
                        "/size" => size_route::handle(&app, &body),
                        "/worktree" => worktree_route::handle(&app, pty_id, &body),
                        "/db" => db_route::handle(&app, pty_id, &body),
                        "/pane" => pane_route::handle(&app, pty_id, &body),
                        _ => ci::handle(&app, &body),
                    };
                    respond_json(req, code, &json);
                });
            },
            |report: StatusLineReport| {
                usage::report(&app, report.windows);
                if let Some((id, size)) = report.context_window {
                    transcript::report_status_window(&app, &id, size);
                }
            },
        )
    });
}

fn new_token() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Answers requests until the listener fails, passing each accepted hook event to
/// `on_event`, each accepted `/cli` command to `on_cli`, and each accepted `/ci`, `/size`,
/// `/worktree`, `/db`, or `/pane` request, unanswered, to `on_ci`, which must answer it off this thread,
/// and each accepted `/usage` report to `on_usage`. `pane_live` says whether a pty id belongs to
/// a running pane. Nothing here waits on the front end, a forge, or a client: connections are
/// read on threads of their own and only complete, admitted requests reach this loop.
fn serve(
    listener: TcpListener,
    token: &str,
    mut on_event: impl FnMut(HookEvent),
    pane_live: impl Fn(u32) -> bool + Send + Sync + 'static,
    mut on_cli: impl FnMut(cli::CliCommand),
    mut on_ci: impl FnMut(Request, Vec<u8>),
    mut on_usage: impl FnMut(StatusLineReport),
) {
    let pane_live = Arc::new(pane_live);
    let (tx, rx) = mpsc::channel();
    {
        let token: Arc<str> = token.into();
        let pane_live = Arc::clone(&pane_live);
        thread::spawn(move || accept(listener, token, pane_live, tx));
    }
    for (req, body) in rx {
        // A request whose handling panics is dropped unanswered instead of ending this loop,
        // which would silence every later hook event and `bb` command.
        let _ = panic::catch_unwind(AssertUnwindSafe(|| {
            answer(req, body, token, &mut on_event, &*pane_live, &mut on_cli, &mut on_ci, &mut on_usage)
        }));
    }
}

/// Releases a connection's place in the `MAX_CONNECTIONS` count when dropped.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn accept<F: Fn(u32) -> bool + Send + Sync + 'static>(
    listener: TcpListener,
    token: Arc<str>,
    pane_live: Arc<F>,
    tx: mpsc::Sender<(Request, Vec<u8>)>,
) {
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            // Accept errors such as running out of handles tend to repeat; don't spin on them.
            thread::sleep(Duration::from_millis(50));
            continue;
        };
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            http::refuse_busy(stream);
            continue;
        }
        let slot = Slot(Arc::clone(&open));
        let (token, pane_live, tx) = (Arc::clone(&token), Arc::clone(&pane_live), tx.clone());
        // The slot moves into the closure, so a failed spawn still releases it.
        let _ = thread::Builder::new().name("hooks-conn".into()).spawn(move || {
            let _slot = slot;
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                if let Some(admitted) = receive(stream, &token, &*pane_live) {
                    let _ = tx.send(admitted);
                }
            }));
        });
    }
}

/// Reads one request under `READ_DEADLINE`. A request is admitted from its head before any
/// of its body is read; a rejection is answered here and its body never buffered.
fn receive(stream: std::net::TcpStream, token: &str, pane_live: &impl Fn(u32) -> bool) -> Option<(Request, Vec<u8>)> {
    let deadline = Instant::now() + READ_DEADLINE;
    let mut req = match http::read_head(stream, deadline) {
        Ok(req) => req,
        Err((stream, e)) => {
            if let Some(code) = e.status() {
                http::reject_stream(stream, code);
            }
            return None;
        }
    };
    if let Err((code, json)) = admit(token, &req, pane_live) {
        match json {
            Some(json) => req.reject(code, Some("application/json"), json.as_bytes()),
            None => req.reject(code, None, b""),
        }
        return None;
    }
    match req.read_body(deadline) {
        Ok(body) => Some((req, body)),
        Err(_) => {
            req.reject(408, None, b"");
            None
        }
    }
}

/// Decides from the head alone whether a request's body is worth reading: the same method,
/// token, pane, and declared-size checks, in the same order and with the same answers, that
/// the route's handler makes once it has the body.
fn admit(token: &str, req: &Request, pane_live: &impl Fn(u32) -> bool) -> Result<(), (u16, Option<String>)> {
    let path = route(req);
    let declared = declared_len(req);
    let token_header = req.header("X-Bashboard-Token");
    let pane_header = req.header("X-Bashboard-Pane");
    if is_ci_route(path) {
        return check_ci(token, req.method(), token_header, pane_header, &[], declared, ci_body_cap(path), pane_live)
            .map_err(|(code, msg)| (code, Some(serde_json::json!({ "error": msg }).to_string())));
    }
    let cap = match path {
        "/hook" | "/usage" => MAX_BODY,
        "/cli" => MAX_CLI_BODY,
        _ => return Err((404, None)),
    };
    if *req.method() != Method::Post {
        return Err((404, None));
    }
    if !token_header.is_some_and(|t| token_matches(token, t)) {
        return Err((403, None));
    }
    if path == "/cli" && !pane_header.and_then(|p| p.trim().parse::<u32>().ok()).is_some_and(pane_live) {
        return Err((404, None));
    }
    if declared.is_some_and(|n| n > cap) {
        return Err((413, None));
    }
    Ok(())
}

fn declared_len(req: &Request) -> Option<usize> {
    req.content_length().map(|n| usize::try_from(n).unwrap_or(usize::MAX))
}

fn route(req: &Request) -> &str {
    req.url().split('?').next().unwrap_or("")
}

/// `/size`, `/worktree`, `/db`, and `/pane` share `/ci`'s admission and handoff; the handler in
/// `init` tells them apart.
fn is_ci_route(path: &str) -> bool {
    matches!(path, "/ci" | "/size" | "/worktree" | "/db" | "/pane")
}

/// The largest body a `/ci`-style route takes.
fn ci_body_cap(path: &str) -> usize {
    if path == "/db" || path == "/pane" {
        MAX_DB_BODY
    } else {
        MAX_CI_BODY
    }
}

/// The calling pane of an admitted `/ci`-style request, whose admission checked the header
/// names a live pane.
fn pane_of(req: &Request) -> u32 {
    req.header("X-Bashboard-Pane").and_then(|p| p.trim().parse::<u32>().ok()).unwrap_or_default()
}

fn respond_json(req: Request, code: u16, json: &serde_json::Value) {
    req.respond(code, Some("application/json"), json.to_string().as_bytes());
}

#[allow(clippy::too_many_arguments)]
fn answer(
    req: Request,
    body: Vec<u8>,
    token: &str,
    on_event: &mut impl FnMut(HookEvent),
    pane_live: &impl Fn(u32) -> bool,
    on_cli: &mut impl FnMut(cli::CliCommand),
    on_ci: &mut impl FnMut(Request, Vec<u8>),
    on_usage: &mut impl FnMut(StatusLineReport),
) {
    let path = route(&req).to_string();
    let content_length = declared_len(&req);
    if is_ci_route(&path) {
        match check_ci(
            token,
            req.method(),
            req.header("X-Bashboard-Token"),
            req.header("X-Bashboard-Pane"),
            &body,
            content_length,
            ci_body_cap(&path),
            pane_live,
        ) {
            Ok(()) => on_ci(req, body),
            Err((code, msg)) => respond_json(req, code, &serde_json::json!({ "error": msg })),
        }
        return;
    }
    if path == "/usage" {
        let (code, report) = handle_usage(
            token,
            req.method(),
            req.header("X-Bashboard-Token"),
            req.header("X-Bashboard-Agent"),
            &body,
            content_length,
        );
        if let Some(report) = report {
            on_usage(report);
        }
        req.respond(code, None, b"");
        return;
    }
    if path == "/cli" {
        let (code, error, cmd) = handle_cli(
            token,
            req.method(),
            req.header("X-Bashboard-Token"),
            req.header("X-Bashboard-Pane"),
            &body,
            content_length,
            pane_live,
        );
        if let Some(cmd) = cmd {
            on_cli(cmd);
        }
        match error {
            Some(json) => req.respond(code, Some("application/json"), json.as_bytes()),
            None => req.respond(code, None, b""),
        }
        return;
    }
    let (code, ev) = handle(
        token,
        req.method(),
        req.url(),
        req.header("X-Bashboard-Token"),
        req.header("X-Bashboard-Pane"),
        req.header("X-Bashboard-Agent"),
        req.header("X-Bashboard-Event"),
        &body,
        content_length,
        now_ms(),
    );
    if let Some(ev) = ev {
        on_event(ev);
    }
    req.respond(code, None, b"");
}

/// Equal-length strings are compared without early exit so timing does not reveal a prefix.
fn token_matches(expected: &str, given: &str) -> bool {
    let (a, b) = (expected.as_bytes(), given.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[allow(clippy::too_many_arguments)]
fn handle(
    token: &str,
    method: &Method,
    url: &str,
    token_header: Option<&str>,
    pane_header: Option<&str>,
    agent_header: Option<&str>,
    event_header: Option<&str>,
    body: &[u8],
    content_length: Option<usize>,
    now: u64,
) -> (u16, Option<HookEvent>) {
    let path = url.split('?').next().unwrap_or("");
    if *method != Method::Post || path != "/hook" {
        return (404, None);
    }
    if !token_header.is_some_and(|t| token_matches(token, t)) {
        return (403, None);
    }
    if content_length.is_some_and(|n| n > MAX_BODY) || body.len() > MAX_BODY {
        return (413, None);
    }
    // An absent header is a hook from before agents were tagged, which only Claude ran.
    let agent = match agent_header {
        None => AgentId::Claude,
        Some(a) => match AgentId::parse(a.trim()) {
            Some(a) => a,
            None => return (400, None),
        },
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(body) else {
        return (400, None);
    };
    let field = |name: &str| json.get(name).and_then(|v| v.as_str()).map(str::to_owned);
    // Copilot's documented `Notification` payload carries camelCase `sessionId` beside its
    // snake_case fields, unlike its other PascalCase events.
    let Some(session_id) = field("session_id").or_else(|| field("sessionId")) else {
        return (400, None);
    };
    let ev = HookEvent {
        session_id,
        // `bb hook <agent> <event>` sends the event as a header for agents whose payload
        // does not name it; the payload wins when it does.
        hook_event_name: field("hook_event_name")
            .or_else(|| event_header.map(|e| e.trim().to_owned()).filter(|e| !e.is_empty()))
            .unwrap_or_default(),
        cwd: field("cwd"),
        message: field("message"),
        notification_type: field("notification_type"),
        pane_id: pane_header.and_then(|p| p.trim().parse().ok()),
        at: now,
        agent,
        transcript_path: field("transcript_path"),
        permission_mode: field("permission_mode"),
        tool_name: field("tool_name"),
        tool_description: json
            .get("tool_input")
            .and_then(|t| t.get("description"))
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        background_tasks: background_tasks(&json),
        agent_id: field("agent_id"),
    };
    (204, Some(ev))
}

/// What one status line input reports: its rate-limit windows, and the session's id and
/// context window size.
#[derive(Debug, PartialEq)]
struct StatusLineReport {
    windows: Vec<UsageWindow>,
    context_window: Option<(String, u64)>,
}

/// Answers `POST /usage`, a Claude Code status line input from `bb statusline`, on `/hook`'s
/// terms: token only, no pane check, since Claude Code may run outside a Bashboard pane. An
/// input with no rate limits is still a 204, with no windows.
fn handle_usage(
    token: &str,
    method: &Method,
    token_header: Option<&str>,
    agent_header: Option<&str>,
    body: &[u8],
    content_length: Option<usize>,
) -> (u16, Option<StatusLineReport>) {
    if *method != Method::Post {
        return (404, None);
    }
    if !token_header.is_some_and(|t| token_matches(token, t)) {
        return (403, None);
    }
    if content_length.is_some_and(|n| n > MAX_BODY) || body.len() > MAX_BODY {
        return (413, None);
    }
    let agent = match agent_header {
        None => AgentId::Claude,
        Some(a) => match AgentId::parse(a.trim()) {
            Some(a) => a,
            None => return (400, None),
        },
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(body) else {
        return (400, None);
    };
    let report = StatusLineReport {
        windows: usage::from_claude_status_line(agent, &json),
        context_window: transcript::status_line_window(&json),
    };
    (204, Some(report))
}

/// Answers `POST /cli`: status, a JSON body for a 400, and the resolved command on success.
/// Unlike `/hook`, the pane header is required and must name a live pty.
fn handle_cli(
    token: &str,
    method: &Method,
    token_header: Option<&str>,
    pane_header: Option<&str>,
    body: &[u8],
    content_length: Option<usize>,
    pane_live: &impl Fn(u32) -> bool,
) -> (u16, Option<String>, Option<cli::CliCommand>) {
    if *method != Method::Post {
        return (404, None, None);
    }
    if !token_header.is_some_and(|t| token_matches(token, t)) {
        return (403, None, None);
    }
    let pty_id = pane_header.and_then(|p| p.trim().parse::<u32>().ok()).filter(|&id| pane_live(id));
    let Some(pty_id) = pty_id else {
        return (404, None, None);
    };
    if content_length.is_some_and(|n| n > MAX_CLI_BODY) || body.len() > MAX_CLI_BODY {
        return (413, None, None);
    }
    match cli::parse(body, pty_id) {
        Ok(cmd) => (204, None, Some(cmd)),
        Err(msg) => (400, Some(serde_json::json!({ "error": msg }).to_string()), None),
    }
}

/// Admits `POST /ci` (and the routes sharing its handoff, each with its own body `cap`) on the
/// same token and live-pane terms as `/cli`. Rejections carry a JSON
/// error, unlike `/cli`'s, because `bb ci` reports every non-200 by its `error`, and a bad
/// token must not read like the `ship.cliWrites` refusal, which is also a 403.
fn check_ci(
    token: &str,
    method: &Method,
    token_header: Option<&str>,
    pane_header: Option<&str>,
    body: &[u8],
    content_length: Option<usize>,
    cap: usize,
    pane_live: &impl Fn(u32) -> bool,
) -> Result<(), (u16, &'static str)> {
    if *method != Method::Post {
        return Err((404, "not found"));
    }
    if !token_header.is_some_and(|t| token_matches(token, t)) {
        return Err((403, "bad Bashboard token; is this shell inside a Bashboard pane?"));
    }
    if !pane_header.and_then(|p| p.trim().parse::<u32>().ok()).is_some_and(pane_live) {
        return Err((404, "no live Bashboard pane for this shell"));
    }
    if content_length.is_some_and(|n| n > cap) || body.len() > cap {
        return Err((413, "request body too large"));
    }
    Ok(())
}

/// Folds one event into the overlay (design section 7).
fn apply(overlay: &mut HashMap<String, HookOverlay>, ev: &HookEvent) {
    if ev.hook_event_name == "SessionEnd" {
        overlay.remove(&ev.session_id);
        return;
    }
    let entry = overlay
        .entry(ev.session_id.clone())
        .or_insert_with(|| HookOverlay { first_at: ev.at, ..Default::default() });
    entry.last_at = ev.at;
    entry.agent = ev.agent;
    let status = status_for(ev).or_else(|| resumed_by(entry, ev).then_some(HookStatus::Busy));
    if let Some(s) = status {
        entry.status = Some((s, ev.at));
        entry.waiting_message = if s == HookStatus::Waiting { waiting_reason(ev) } else { None };
        entry.background = if s == HookStatus::Background { ev.background_tasks.clone() } else { Vec::new() };
    }
    if let Some(cwd) = &ev.cwd {
        entry.cwd = Some(cwd.clone());
    }
    if let Some(p) = ev.pane_id {
        entry.pane_id = Some(p);
    }
    if let Some(path) = &ev.transcript_path {
        entry.transcript_path = Some(path.clone());
    }
    if let Some(mode) = &ev.permission_mode {
        entry.permission_mode = Some(mode.clone());
    }
}

/// The status an event sets, per its agent's event table; `None` leaves the status as it was.
fn status_for(ev: &HookEvent) -> Option<HookStatus> {
    let kind = ev.notification_type.as_deref();
    match (ev.agent, ev.hook_event_name.as_str()) {
        (_, "UserPromptSubmit") => Some(HookStatus::Busy),
        (AgentId::Claude, "Notification") if needs_input(kind) => Some(HookStatus::Waiting),
        (AgentId::Copilot, "Notification") if copilot_needs_input(kind) => Some(HookStatus::Waiting),
        (AgentId::Codex, "PermissionRequest") => Some(HookStatus::Waiting),
        // Codex sends nothing when an approval is answered, so the approved tool finishing is
        // what clears `Waiting`; Copilot is treated the same way.
        (AgentId::Codex | AgentId::Copilot, "PostToolUse") => Some(HookStatus::Busy),
        (_, "Stop") if !ev.background_tasks.is_empty() => Some(HookStatus::Background),
        (_, "Stop") => Some(HookStatus::Idle),
        (AgentId::Codex, "Interrupt") => Some(HookStatus::Idle),
        _ => None,
    }
}

/// A background subagent the last `Stop` was waiting on has finished, which wakes the session
/// with no prompt of its own. A nested subagent's stop wakes only its parent, so it does not count.
fn resumed_by(entry: &HookOverlay, ev: &HookEvent) -> bool {
    ev.hook_event_name == "SubagentStop"
        && matches!(entry.status, Some((HookStatus::Background, _)))
        && ev.agent_id.as_ref().is_some_and(|id| entry.background.iter().any(|t| &t.id == id))
}

fn waiting_reason(ev: &HookEvent) -> Option<String> {
    match ev.agent {
        AgentId::Codex => waiting_message(ev.tool_description.as_deref())
            .or_else(|| waiting_message(ev.tool_name.as_deref())),
        AgentId::Claude | AgentId::Copilot => waiting_message(ev.message.as_deref()),
    }
}

fn waiting_message(message: Option<&str>) -> Option<String> {
    let text = message?.trim();
    if text.is_empty() {
        return None;
    }
    Some(text.chars().take(MAX_WAITING_MESSAGE).collect())
}

/// Claude Code sends `Notification` for many notices (auth success, plugin and quota notices,
/// finished background agents); only these block on the user. `idle_prompt` is left out because
/// it follows a `Stop`, which already shows `done`, and would re-flag a pane the user has seen.
/// A missing type is an older Claude Code, whose notifications were all prompts.
fn needs_input(notification_type: Option<&str>) -> bool {
    matches!(
        notification_type,
        None | Some(
            "permission_prompt"
                | "worker_permission_prompt"
                | "elicitation_dialog"
                | "elicitation_url_dialog"
                | "agent_needs_input"
        )
    )
}

/// Copilot's blocking notification types. Unlike Claude Code, a missing type is not a prompt.
fn copilot_needs_input(notification_type: Option<&str>) -> bool {
    matches!(notification_type, Some("permission_prompt" | "elicitation_dialog"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    const TOKEN: &str = "abc123";

    fn post(token: Option<&str>, pane: Option<&str>, body: &str) -> (u16, Option<HookEvent>) {
        handle(TOKEN, &Method::Post, "/hook", token, pane, None, None, body.as_bytes(), Some(body.len()), 42)
    }

    fn post_as(agent: Option<&str>, body: &str) -> (u16, Option<HookEvent>) {
        handle(TOKEN, &Method::Post, "/hook", Some(TOKEN), None, agent, None, body.as_bytes(), Some(body.len()), 42)
    }

    fn event(name: &str, pane_id: Option<u32>, at: u64) -> HookEvent {
        HookEvent {
            session_id: "s1".into(),
            hook_event_name: name.into(),
            cwd: None,
            message: None,
            notification_type: None,
            pane_id,
            at,
            agent: AgentId::Claude,
            transcript_path: None,
            permission_mode: None,
            tool_name: None,
            tool_description: None,
            background_tasks: Vec::new(),
            agent_id: None,
        }
    }

    fn agent_event(agent: AgentId, name: &str, at: u64) -> HookEvent {
        HookEvent { agent, ..event(name, None, at) }
    }

    #[test]
    fn event_header_names_the_event_when_the_payload_does_not() {
        let call = |event: Option<&str>, body: &str| {
            handle(TOKEN, &Method::Post, "/hook", Some(TOKEN), None, Some("codex"), event, body.as_bytes(), None, 0)
        };
        let (code, ev) = call(Some("Stop"), r#"{"session_id":"s1"}"#);
        assert_eq!(code, 204);
        assert_eq!(ev.unwrap().hook_event_name, "Stop");
        let (_, ev) = call(Some("Stop"), r#"{"session_id":"s1","hook_event_name":"SessionStart"}"#);
        assert_eq!(ev.unwrap().hook_event_name, "SessionStart");
        let (_, ev) = call(None, r#"{"session_id":"s1"}"#);
        assert_eq!(ev.unwrap().hook_event_name, "");
    }

    #[test]
    fn token_must_match() {
        let body = r#"{"session_id":"s1"}"#;
        assert_eq!(post(None, None, body).0, 403);
        assert_eq!(post(Some("abc124"), None, body).0, 403);
        assert_eq!(post(Some("abc12"), None, body).0, 403);
        assert_eq!(post(Some(TOKEN), None, body).0, 204);
    }

    #[test]
    fn oversized_bodies_are_rejected() {
        let small = br#"{"session_id":"s1"}"#;
        let by_header =
            handle(TOKEN, &Method::Post, "/hook", Some(TOKEN), None, None, None, small, Some(MAX_BODY + 1), 0);
        assert_eq!(by_header.0, 413);
        let big = vec![b' '; MAX_BODY + 1];
        let by_length = handle(TOKEN, &Method::Post, "/hook", Some(TOKEN), None, None, None, &big, None, 0);
        assert_eq!(by_length.0, 413);
    }

    #[test]
    fn bad_json_and_missing_session_id_are_400() {
        assert_eq!(post(Some(TOKEN), None, "not json").0, 400);
        assert_eq!(post(Some(TOKEN), None, r#"{"cwd":"/x"}"#).0, 400);
        assert_eq!(post(Some(TOKEN), None, r#"{"session_id":7}"#).0, 400);
    }

    #[test]
    fn other_paths_and_methods_are_404() {
        let body = br#"{"session_id":"s1"}"#;
        let get = handle(TOKEN, &Method::Get, "/hook", Some(TOKEN), None, None, None, body, None, 0);
        assert_eq!(get.0, 404);
        let other = handle(TOKEN, &Method::Post, "/other", Some(TOKEN), None, None, None, body, None, 0);
        assert_eq!(other.0, 404);
    }

    #[test]
    fn keeps_only_known_fields() {
        let body = r#"{"session_id":"s1","hook_event_name":"Notification","cwd":"C:\\x",
            "message":"needs you","notification_type":"permission_prompt","transcript_path":"C:\\t.jsonl",
            "permission_mode":"bypassPermissions","extra":1}"#;
        let (code, ev) = post(Some(TOKEN), Some("7"), body);
        assert_eq!(code, 204);
        let ev = ev.unwrap();
        assert_eq!(
            ev,
            HookEvent {
                session_id: "s1".into(),
                hook_event_name: "Notification".into(),
                cwd: Some("C:\\x".into()),
                message: Some("needs you".into()),
                notification_type: Some("permission_prompt".into()),
                pane_id: Some(7),
                at: 42,
                agent: AgentId::Claude,
                transcript_path: Some("C:\\t.jsonl".into()),
                permission_mode: Some("bypassPermissions".into()),
                tool_name: None,
                tool_description: None,
                background_tasks: Vec::new(),
                agent_id: None,
            }
        );
        let json = serde_json::to_value(&ev).unwrap();
        let keys: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            ["sessionId", "hookEventName", "cwd", "message", "notificationType", "paneId", "at", "agent"]
        );
        assert_eq!(json["agent"], "claude");
    }

    #[test]
    fn agent_header_is_parsed() {
        let body = r#"{"session_id":"s1"}"#;
        assert_eq!(post_as(None, body).1.unwrap().agent, AgentId::Claude);
        assert_eq!(post_as(Some("claude"), body).1.unwrap().agent, AgentId::Claude);
        assert_eq!(post_as(Some("codex"), body).1.unwrap().agent, AgentId::Codex);
        assert_eq!(post_as(Some(" copilot "), body).1.unwrap().agent, AgentId::Copilot);
        assert_eq!(post_as(Some("gemini"), body), (400, None));
        assert_eq!(post_as(Some(""), body), (400, None));
    }

    #[test]
    fn copilot_notification_session_id_is_camel_case() {
        // The documented Copilot `Notification` input, camelCase id beside snake_case fields.
        let body = r#"{"sessionId":"c1","timestamp":"2026-11-06T00:00:00Z","cwd":"C:\\r",
            "hook_event_name":"Notification","message":"Allow shell?","title":"Permission",
            "notification_type":"permission_prompt"}"#;
        let ev = post_as(Some("copilot"), body).1.unwrap();
        assert_eq!(ev.session_id, "c1");
        assert_eq!(ev.notification_type.as_deref(), Some("permission_prompt"));
        // snake_case wins when both are present.
        let both = r#"{"session_id":"s1","sessionId":"c1"}"#;
        assert_eq!(post_as(Some("copilot"), both).1.unwrap().session_id, "s1");
    }

    #[test]
    fn tool_fields_are_parsed() {
        let body = r#"{"session_id":"s1","hook_event_name":"PermissionRequest","tool_name":"Bash",
            "tool_input":{"command":"rm x","description":"Remove x"}}"#;
        let ev = post_as(Some("codex"), body).1.unwrap();
        assert_eq!(ev.tool_name.as_deref(), Some("Bash"));
        assert_eq!(ev.tool_description.as_deref(), Some("Remove x"));
        let ev = post_as(Some("codex"), r#"{"session_id":"s1","tool_input":{"description":3}}"#).1.unwrap();
        assert_eq!(ev.tool_description, None);
    }

    #[test]
    fn pane_header_must_parse() {
        let body = r#"{"session_id":"s1"}"#;
        assert_eq!(post(Some(TOKEN), Some("nope"), body).1.unwrap().pane_id, None);
        assert_eq!(post(Some(TOKEN), Some("-1"), body).1.unwrap().pane_id, None);
        assert_eq!(post(Some(TOKEN), None, body).1.unwrap().pane_id, None);
    }

    #[test]
    fn event_mapping() {
        let mut o = HashMap::new();
        apply(&mut o, &event("SessionStart", Some(3), 1));
        assert_eq!(o["s1"], HookOverlay { status: None, pane_id: Some(3), last_at: 1, first_at: 1, ..Default::default() });
        apply(&mut o, &event("UserPromptSubmit", None, 2));
        assert_eq!(
            o["s1"],
            HookOverlay {
                status: Some((HookStatus::Busy, 2)),
                pane_id: Some(3),
                last_at: 2,
                first_at: 1,
                ..Default::default()
            }
        );
        apply(&mut o, &event("Notification", Some(4), 3));
        assert_eq!(
            o["s1"],
            HookOverlay {
                status: Some((HookStatus::Waiting, 3)),
                pane_id: Some(4),
                last_at: 3,
                first_at: 1,
                ..Default::default()
            }
        );
        apply(&mut o, &event("PreToolUse", None, 4));
        assert_eq!(o["s1"].status, Some((HookStatus::Waiting, 3)));
        assert_eq!(o["s1"].last_at, 4);
        apply(&mut o, &event("Stop", None, 5));
        assert_eq!(o["s1"].status, Some((HookStatus::Idle, 5)));
        apply(&mut o, &event("SessionEnd", Some(9), 6));
        assert!(o.is_empty());
    }

    #[test]
    fn stop_keeps_running_background_agents_but_not_shells() {
        let body = r#"{"session_id":"s1","hook_event_name":"Stop","background_tasks":[
            {"id":"a1","type":"subagent","status":"running","description":"Drift review"},
            {"id":"b1","type":"shell","status":"running","description":"pnpm dev"},
            {"id":"m1","type":"monitor","status":"running","description":"tail"},
            {"id":"w1","type":"workflow","status":"pending","description":"wf"},
            {"id":"a2","type":"subagent","status":"completed","description":"done"}]}"#;
        let ev = post_as(None, body).1.unwrap();
        let ids: Vec<&str> = ev.background_tasks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["a1", "w1"]);
        assert_eq!(ev.background_tasks[0].description, "Drift review");
        let only_shell = r#"{"session_id":"s1","hook_event_name":"Stop","background_tasks":[
            {"id":"b1","type":"shell","status":"running"}]}"#;
        assert!(post_as(None, only_shell).1.unwrap().background_tasks.is_empty());
        let agent = post_as(None, r#"{"session_id":"s1","hook_event_name":"SubagentStop","agent_id":"a1"}"#).1.unwrap();
        assert_eq!(agent.agent_id.as_deref(), Some("a1"));
    }

    #[test]
    fn background_wait_and_wake() {
        let task = |id: &str| BackgroundTask { id: id.into(), kind: "subagent".into(), description: String::new() };
        let stop = |tasks: Vec<BackgroundTask>, at| HookEvent { background_tasks: tasks, ..event("Stop", None, at) };
        let sub_stop = |id: &str, at| HookEvent { agent_id: Some(id.into()), ..event("SubagentStop", None, at) };
        let mut o = HashMap::new();
        apply(&mut o, &event("UserPromptSubmit", None, 1));
        // A foreground subagent finishing mid-turn changes nothing.
        apply(&mut o, &sub_stop("a1", 2));
        assert_eq!(o["s1"].status, Some((HookStatus::Busy, 1)));
        apply(&mut o, &stop(vec![task("a1"), task("a2")], 3));
        assert_eq!(o["s1"].status, Some((HookStatus::Background, 3)));
        assert_eq!(o["s1"].background.len(), 2);
        // A nested agent's stop wakes only its parent agent.
        apply(&mut o, &sub_stop("nested", 4));
        assert_eq!(o["s1"].status, Some((HookStatus::Background, 3)));
        apply(&mut o, &event("SubagentStart", None, 5));
        assert_eq!(o["s1"].status, Some((HookStatus::Background, 3)));
        apply(&mut o, &sub_stop("a1", 6));
        assert_eq!(o["s1"].status, Some((HookStatus::Busy, 6)));
        assert!(o["s1"].background.is_empty());
        apply(&mut o, &stop(vec![task("a2")], 7));
        assert_eq!(o["s1"].status, Some((HookStatus::Background, 7)));
        apply(&mut o, &sub_stop("a2", 8));
        apply(&mut o, &stop(Vec::new(), 9));
        assert_eq!(o["s1"].status, Some((HookStatus::Idle, 9)));
        assert!(o["s1"].background.is_empty());
    }

    #[test]
    fn transcript_path_follows_events() {
        let with_path = |name: &str, path: &str, at: u64| HookEvent {
            transcript_path: Some(path.into()),
            ..event(name, None, at)
        };
        let mut o = HashMap::new();
        apply(&mut o, &with_path("SessionStart", "a.jsonl", 1));
        assert_eq!(o["s1"].transcript_path.as_deref(), Some("a.jsonl"));
        apply(&mut o, &event("UserPromptSubmit", None, 2));
        assert_eq!(o["s1"].transcript_path.as_deref(), Some("a.jsonl"));
        apply(&mut o, &with_path("Stop", "b.jsonl", 3));
        assert_eq!(o["s1"].transcript_path.as_deref(), Some("b.jsonl"));
        apply(&mut o, &with_path("SessionEnd", "b.jsonl", 4));
        assert!(o.is_empty());
    }

    #[test]
    fn permission_mode_follows_events() {
        let with_mode = |name: &str, mode: &str, at: u64| HookEvent {
            permission_mode: Some(mode.into()),
            ..event(name, None, at)
        };
        let mut o = HashMap::new();
        apply(&mut o, &with_mode("UserPromptSubmit", "default", 1));
        assert_eq!(o["s1"].permission_mode.as_deref(), Some("default"));
        apply(&mut o, &with_mode("Stop", "bypassPermissions", 2));
        assert_eq!(o["s1"].permission_mode.as_deref(), Some("bypassPermissions"));
        apply(&mut o, &event("Notification", None, 3));
        assert_eq!(o["s1"].permission_mode.as_deref(), Some("bypassPermissions"));
    }

    #[test]
    fn only_blocking_notifications_wait() {
        let notify = |kind: &str, at: u64| HookEvent {
            notification_type: Some(kind.into()),
            ..event("Notification", None, at)
        };
        let mut o = HashMap::new();
        apply(&mut o, &event("Stop", None, 1));
        for (i, kind) in ["idle_prompt", "auth_success", "plugin_notification", "agent_completed"].iter().enumerate() {
            apply(&mut o, &notify(kind, 2 + i as u64));
            assert_eq!(o["s1"].status, Some((HookStatus::Idle, 1)), "{kind}");
        }
        apply(&mut o, &notify("permission_prompt", 9));
        assert_eq!(o["s1"].status, Some((HookStatus::Waiting, 9)));
    }

    #[test]
    fn waiting_message_follows_status() {
        let notify = |message: Option<String>, kind: &str, at: u64| HookEvent {
            message,
            notification_type: Some(kind.into()),
            ..event("Notification", None, at)
        };
        let mut o = HashMap::new();
        apply(
            &mut o,
            &notify(Some("  Claude needs your permission to use Bash  ".into()), "permission_prompt", 1),
        );
        assert_eq!(o["s1"].waiting_message.as_deref(), Some("Claude needs your permission to use Bash"));

        apply(&mut o, &notify(Some("ignored".into()), "idle_prompt", 2));
        assert_eq!(o["s1"].waiting_message.as_deref(), Some("Claude needs your permission to use Bash"));
        assert_eq!(o["s1"].status, Some((HookStatus::Waiting, 1)));

        apply(&mut o, &event("UserPromptSubmit", None, 3));
        assert_eq!(o["s1"].waiting_message, None);

        apply(&mut o, &notify(Some("again".into()), "permission_prompt", 4));
        assert_eq!(o["s1"].waiting_message.as_deref(), Some("again"));
        apply(&mut o, &event("Stop", None, 5));
        assert_eq!(o["s1"].waiting_message, None);

        apply(&mut o, &notify(None, "permission_prompt", 6));
        assert_eq!(o["s1"].status, Some((HookStatus::Waiting, 6)));
        assert_eq!(o["s1"].waiting_message, None);

        apply(&mut o, &notify(Some("   ".into()), "permission_prompt", 7));
        assert_eq!(o["s1"].waiting_message, None);
    }

    #[test]
    fn waiting_message_is_cut_by_characters() {
        let long = "\u{e9}".repeat(300);
        let ev = HookEvent {
            message: Some(long),
            notification_type: Some("permission_prompt".into()),
            ..event("Notification", None, 1)
        };
        let mut o = HashMap::new();
        apply(&mut o, &ev);
        let kept = o["s1"].waiting_message.as_deref().unwrap();
        assert_eq!(kept.chars().count(), MAX_WAITING_MESSAGE);
        assert!(kept.chars().all(|c| c == '\u{e9}'));
    }

    #[test]
    fn overlay_keeps_agent_cwd_and_first_at() {
        let mut o = HashMap::new();
        let start = HookEvent { cwd: Some("C:\\a".into()), ..agent_event(AgentId::Codex, "SessionStart", 5) };
        apply(&mut o, &start);
        assert_eq!(o["s1"].agent, AgentId::Codex);
        assert_eq!((o["s1"].first_at, o["s1"].last_at), (5, 5));
        assert_eq!(o["s1"].cwd.as_deref(), Some("C:\\a"));
        apply(&mut o, &agent_event(AgentId::Codex, "UserPromptSubmit", 8));
        assert_eq!((o["s1"].first_at, o["s1"].last_at), (5, 8));
        assert_eq!(o["s1"].cwd.as_deref(), Some("C:\\a"));
        apply(&mut o, &HookEvent { cwd: Some("C:\\b".into()), ..agent_event(AgentId::Codex, "Stop", 9) });
        assert_eq!(o["s1"].cwd.as_deref(), Some("C:\\b"));
    }

    #[test]
    fn codex_event_table() {
        let mut o = HashMap::new();
        let codex = |name: &str, at| agent_event(AgentId::Codex, name, at);
        apply(&mut o, &HookEvent { pane_id: Some(2), ..codex("SessionStart", 1) });
        assert_eq!(o["s1"].status, None);
        assert_eq!(o["s1"].pane_id, Some(2));
        apply(&mut o, &codex("UserPromptSubmit", 2));
        assert_eq!(o["s1"].status, Some((HookStatus::Busy, 2)));
        let ask = |tool_name: Option<&str>, description: Option<&str>, at| HookEvent {
            tool_name: tool_name.map(Into::into),
            tool_description: description.map(Into::into),
            ..codex("PermissionRequest", at)
        };
        apply(&mut o, &ask(Some("Bash"), Some(" Remove the build folder "), 3));
        assert_eq!(o["s1"].status, Some((HookStatus::Waiting, 3)));
        assert_eq!(o["s1"].waiting_message.as_deref(), Some("Remove the build folder"));
        apply(&mut o, &codex("PostToolUse", 4));
        assert_eq!(o["s1"].status, Some((HookStatus::Busy, 4)));
        assert_eq!(o["s1"].waiting_message, None);
        apply(&mut o, &ask(Some("apply_patch"), None, 5));
        assert_eq!(o["s1"].waiting_message.as_deref(), Some("apply_patch"));
        apply(&mut o, &ask(Some("Bash"), Some("  "), 6));
        assert_eq!(o["s1"].waiting_message.as_deref(), Some("Bash"));
        apply(&mut o, &codex("Stop", 7));
        assert_eq!(o["s1"].status, Some((HookStatus::Idle, 7)));
        apply(&mut o, &codex("UserPromptSubmit", 8));
        apply(&mut o, &codex("Interrupt", 9));
        assert_eq!(o["s1"].status, Some((HookStatus::Idle, 9)));
        let notice = HookEvent { notification_type: Some("permission_prompt".into()), ..codex("Notification", 10) };
        apply(&mut o, &notice);
        assert_eq!(o["s1"].status, Some((HookStatus::Idle, 9)));
        apply(&mut o, &codex("SessionEnd", 11));
        assert!(o.is_empty());
    }

    #[test]
    fn copilot_event_table() {
        let mut o = HashMap::new();
        let copilot = |name: &str, at| agent_event(AgentId::Copilot, name, at);
        let notify = |kind: Option<&str>, at| HookEvent {
            notification_type: kind.map(Into::into),
            message: Some("Allow shell?".into()),
            ..copilot("Notification", at)
        };
        apply(&mut o, &HookEvent { pane_id: Some(4), ..copilot("SessionStart", 1) });
        assert_eq!((o["s1"].status, o["s1"].pane_id, o["s1"].agent), (None, Some(4), AgentId::Copilot));
        apply(&mut o, &copilot("UserPromptSubmit", 2));
        assert_eq!(o["s1"].status, Some((HookStatus::Busy, 2)));
        let ignored = ["agent_idle", "shell_completed", "agent_completed", "worker_permission_prompt"];
        for (i, kind) in ignored.iter().enumerate() {
            apply(&mut o, &notify(Some(kind), 3 + i as u64));
            assert_eq!(o["s1"].status, Some((HookStatus::Busy, 2)), "{kind}");
        }
        apply(&mut o, &notify(None, 10));
        assert_eq!(o["s1"].status, Some((HookStatus::Busy, 2)));
        apply(&mut o, &notify(Some("permission_prompt"), 11));
        assert_eq!(o["s1"].status, Some((HookStatus::Waiting, 11)));
        assert_eq!(o["s1"].waiting_message.as_deref(), Some("Allow shell?"));
        apply(&mut o, &copilot("PostToolUse", 12));
        assert_eq!(o["s1"].status, Some((HookStatus::Busy, 12)));
        assert_eq!(o["s1"].waiting_message, None);
        apply(&mut o, &notify(Some("elicitation_dialog"), 13));
        assert_eq!(o["s1"].status, Some((HookStatus::Waiting, 13)));
        apply(&mut o, &copilot("Stop", 14));
        assert_eq!(o["s1"].status, Some((HookStatus::Idle, 14)));
        apply(&mut o, &copilot("Interrupt", 15));
        assert_eq!(o["s1"].status, Some((HookStatus::Idle, 14)));
        apply(&mut o, &copilot("SessionEnd", 16));
        assert!(o.is_empty());
    }

    #[test]
    fn claude_ignores_other_agents_events() {
        let mut o = HashMap::new();
        apply(&mut o, &event("UserPromptSubmit", None, 1));
        for (i, name) in ["PostToolUse", "PermissionRequest", "Interrupt"].iter().enumerate() {
            apply(&mut o, &event(name, None, 2 + i as u64));
            assert_eq!(o["s1"].status, Some((HookStatus::Busy, 1)), "{name}");
        }
        apply(&mut o, &event("Notification", None, 9));
        assert_eq!(o["s1"].status, Some((HookStatus::Waiting, 9)));
    }

    #[test]
    fn prune_keeps_live_and_recent_entries() {
        let entry = |last_at| HookOverlay { last_at, ..Default::default() };
        let mut o = HashMap::from([
            ("live".to_string(), entry(0)),
            ("recent".to_string(), entry(50_000)),
            ("stale".to_string(), entry(39_999)),
        ]);
        prune(&mut o, &HashSet::from(["live"]), 100_000);
        let mut kept: Vec<&str> = o.keys().map(String::as_str).collect();
        kept.sort();
        assert_eq!(kept, ["live", "recent"]);
    }

    fn raw_post(addr: std::net::SocketAddr, token: &str) -> String {
        let body = r#"{"session_id":"s1","hook_event_name":"Stop"}"#;
        let mut stream = TcpStream::connect(addr).unwrap();
        write!(
            stream,
            "POST /hook HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Bashboard-Token: {token}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn serves_over_loopback() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || serve(server, TOKEN, |ev| tx.send(ev).unwrap(), |_| false, |_| {}, |_, _| {}, |_| {}));

        assert!(raw_post(addr, TOKEN).starts_with("HTTP/1.1 204"));
        assert_eq!(rx.recv().unwrap().hook_event_name, "Stop");
        assert!(raw_post(addr, "wrong!").starts_with("HTTP/1.1 403"));
        assert!(rx.try_recv().is_err());
    }

    fn usage_post(token: Option<&str>, agent: Option<&str>, body: &[u8], len: Option<usize>) -> (u16, Option<Vec<UsageWindow>>) {
        let (code, report) = handle_usage(TOKEN, &Method::Post, token, agent, body, len);
        (code, report.map(|r| r.windows))
    }

    const STATUS_LINE: &str = r#"{"session_id":"s1","context_window":{"context_window_size":200000},"rate_limits":{"five_hour":{"used_percentage":84,"resets_at":1999999999}}}"#;

    #[test]
    fn usage_admits_on_hook_terms() {
        let body = STATUS_LINE.as_bytes();
        let (code, windows) = usage_post(Some(TOKEN), Some("claude"), body, Some(body.len()));
        assert_eq!(code, 204);
        let windows = windows.unwrap();
        assert_eq!((windows.len(), windows[0].agent, windows[0].label.as_str()), (1, AgentId::Claude, "5-hour"));
        assert_eq!((windows[0].used_percent, windows[0].resets_at), (84.0, Some(1999999999)));
        // No pane header is needed, and an absent agent header is Claude.
        assert_eq!(usage_post(Some(TOKEN), None, body, None).1.unwrap()[0].agent, AgentId::Claude);
        assert_eq!(usage_post(None, Some("claude"), body, None), (403, None));
        assert_eq!(usage_post(Some("wrong!"), Some("claude"), body, None), (403, None));
        assert_eq!(usage_post(Some(TOKEN), Some("gemini"), body, None), (400, None));
        assert_eq!(usage_post(Some(TOKEN), Some("claude"), b"not json", None), (400, None));
        assert_eq!(usage_post(Some(TOKEN), Some("claude"), body, Some(MAX_BODY + 1)), (413, None));
        let big = vec![b' '; MAX_BODY + 1];
        assert_eq!(usage_post(Some(TOKEN), Some("claude"), &big, None), (413, None));
        let get = handle_usage(TOKEN, &Method::Get, Some(TOKEN), Some("claude"), body, None);
        assert_eq!(get, (404, None));
        let (_, report) = handle_usage(TOKEN, &Method::Post, Some(TOKEN), Some("claude"), body, None);
        assert_eq!(report.unwrap().context_window, Some(("s1".into(), 200_000)));
        // A status line without rate limits (an API-key login) is accepted with no windows.
        assert_eq!(usage_post(Some(TOKEN), Some("claude"), br#"{"model":{}}"#, None), (204, Some(Vec::new())));
    }

    #[test]
    fn serves_usage_over_loopback() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            serve(
                server,
                TOKEN,
                |_| panic!("/usage must not reach the /hook path"),
                |_| false,
                |_| panic!("/usage must not reach the /cli path"),
                |_, _| panic!("/usage must not be handed off"),
                |w| tx.send(w).unwrap(),
            )
        });
        let send = |token: &str| {
            let mut stream = TcpStream::connect(addr).unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
            write!(
                stream,
                "POST /usage HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Bashboard-Token: {token}\r\n\
                 X-Bashboard-Agent: claude\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{STATUS_LINE}",
                STATUS_LINE.len()
            )
            .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            response
        };
        let ok = send(TOKEN);
        assert!(ok.starts_with("HTTP/1.1 204"), "{ok}");
        assert_eq!(rx.recv().unwrap().windows[0].used_percent, 84.0);
        assert!(send("wrong!").starts_with("HTTP/1.1 403"));
        assert!(rx.try_recv().is_err());
    }

    fn cli_post(
        token: Option<&str>,
        pane: Option<&str>,
        body: &[u8],
        len: Option<usize>,
    ) -> (u16, Option<String>, Option<cli::CliCommand>) {
        handle_cli(TOKEN, &Method::Post, token, pane, body, len, &|id| id == 5)
    }

    fn temp_repo(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bashboard-hooks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        dir
    }

    fn cli_body(command: &str, dir: &std::path::Path) -> String {
        serde_json::json!({ "command": command, "args": [], "cwd": dir.to_str().unwrap() }).to_string()
    }

    #[test]
    fn cli_bad_token_is_403() {
        let body = br#"{}"#;
        assert_eq!(cli_post(None, Some("5"), body, None).0, 403);
        assert_eq!(cli_post(Some("nope"), Some("5"), body, None).0, 403);
    }

    #[test]
    fn cli_needs_a_live_pane() {
        let body = br#"{}"#;
        assert_eq!(cli_post(Some(TOKEN), None, body, None).0, 404);
        assert_eq!(cli_post(Some(TOKEN), Some("x"), body, None).0, 404);
        assert_eq!(cli_post(Some(TOKEN), Some("6"), body, None).0, 404);
        let get = handle_cli(TOKEN, &Method::Get, Some(TOKEN), Some("5"), body, None, &|_| true);
        assert_eq!(get.0, 404);
    }

    #[test]
    fn cli_body_cap_is_one_mib() {
        let small = br#"{}"#;
        assert_eq!(cli_post(Some(TOKEN), Some("5"), small, Some(MAX_CLI_BODY + 1)).0, 413);
        let big = vec![b' '; MAX_CLI_BODY + 1];
        assert_eq!(cli_post(Some(TOKEN), Some("5"), &big, None).0, 413);
        // Under the cap: reaches parse, which rejects the JSON.
        let under = vec![b' '; MAX_CLI_BODY];
        assert_eq!(cli_post(Some(TOKEN), Some("5"), &under, Some(under.len())).0, 400);
    }

    #[test]
    fn cli_unknown_command_is_400_with_json_error() {
        let dir = temp_repo("unknown");
        let body = cli_body("frob", &dir);
        let (code, err, cmd) = cli_post(Some(TOKEN), Some("5"), body.as_bytes(), None);
        assert_eq!(code, 400);
        assert!(cmd.is_none());
        let json: serde_json::Value = serde_json::from_str(&err.unwrap()).unwrap();
        assert_eq!(json["error"], "unknown command: frob");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cli_git_in_a_repo_is_204() {
        let dir = temp_repo("git");
        let body = cli_body("git", &dir);
        let (code, err, cmd) = cli_post(Some(TOKEN), Some(" 5 "), body.as_bytes(), Some(body.len()));
        assert_eq!((code, err), (204, None));
        let cmd = cmd.unwrap();
        assert_eq!(cmd.pty_id, 5);
        assert!(!cmd.collapsed);
        assert!(matches!(cmd.action, cli::CliAction::Git { .. }));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hook_stays_capped_at_64_kib() {
        let big = vec![b' '; MAX_BODY + 1];
        let r = handle(TOKEN, &Method::Post, "/hook", Some(TOKEN), None, None, None, &big, Some(big.len()), 0);
        assert_eq!(r.0, 413);
    }

    #[test]
    fn serves_cli_over_loopback() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            serve(server, TOKEN, |_| {}, |id| id == 5, |cmd| tx.send(cmd).unwrap(), |_, _| {}, |_| {})
        });
        let dir = temp_repo("loopback");
        let send = |token: &str, pane: &str, body: &str| {
            let mut stream = TcpStream::connect(addr).unwrap();
            write!(
                stream,
                "POST /cli HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Bashboard-Token: {token}\r\n\
                 X-Bashboard-Pane: {pane}\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            response
        };

        let ok = send(TOKEN, "5", &cli_body("git", &dir));
        assert!(ok.starts_with("HTTP/1.1 204"), "{ok}");
        assert_eq!(rx.recv().unwrap().pty_id, 5);
        assert!(send("wrong!", "5", "{}").starts_with("HTTP/1.1 403"));
        assert!(send(TOKEN, "9", "{}").starts_with("HTTP/1.1 404"));
        let bad = send(TOKEN, "5", &cli_body("frob", &dir));
        assert!(bad.starts_with("HTTP/1.1 400"), "{bad}");
        assert!(bad.to_ascii_lowercase().contains("content-type: application/json"));
        assert!(bad.contains(r#"{"error":"#));
        assert!(rx.try_recv().is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    fn ci_check(token: Option<&str>, pane: Option<&str>, body: &[u8], len: Option<usize>) -> Result<(), u16> {
        check_ci(TOKEN, &Method::Post, token, pane, body, len, MAX_CI_BODY, &|id| id == 5).map_err(|(c, _)| c)
    }

    #[test]
    fn ci_admits_like_cli() {
        assert_eq!(ci_check(Some(TOKEN), Some(" 5 "), b"{}", Some(2)), Ok(()));
        assert_eq!(ci_check(None, Some("5"), b"{}", None), Err(403));
        assert_eq!(ci_check(Some("nope"), Some("5"), b"{}", None), Err(403));
        assert_eq!(ci_check(Some(TOKEN), None, b"{}", None), Err(404));
        assert_eq!(ci_check(Some(TOKEN), Some("6"), b"{}", None), Err(404));
        let get = check_ci(TOKEN, &Method::Get, Some(TOKEN), Some("5"), b"{}", None, MAX_CI_BODY, &|_| true);
        assert_eq!(get.map_err(|(c, _)| c), Err(404));
        assert_eq!(ci_check(Some(TOKEN), Some("5"), b"{}", Some(MAX_CI_BODY + 1)), Err(413));
        let big = vec![b' '; MAX_CI_BODY + 1];
        assert_eq!(ci_check(Some(TOKEN), Some("5"), &big, None), Err(413));
    }

    #[test]
    fn db_takes_a_larger_body_than_ci() {
        assert_eq!(ci_body_cap("/db"), MAX_DB_BODY);
        assert_eq!(ci_body_cap("/pane"), MAX_DB_BODY);
        assert_eq!(ci_body_cap("/ci"), MAX_CI_BODY);
        assert_eq!(ci_body_cap("/worktree"), MAX_CI_BODY);
        let check = |len: usize| {
            check_ci(TOKEN, &Method::Post, Some(TOKEN), Some("5"), b"{}", Some(len), ci_body_cap("/db"), &|id| id == 5)
                .map_err(|(c, _)| c)
        };
        assert_eq!(check(MAX_CI_BODY + 1), Ok(()));
        assert_eq!(check(MAX_DB_BODY + 1), Err(413));
    }

    fn ci_send(addr: std::net::SocketAddr, token: &str, pane: &str, body: &str) -> TcpStream {
        route_send(addr, "/ci", token, pane, body)
    }

    fn route_send(
        addr: std::net::SocketAddr,
        path: &str,
        token: &str,
        pane: &str,
        body: &str,
    ) -> TcpStream {
        let mut stream = TcpStream::connect(addr).unwrap();
        // A broken handoff fails the test instead of hanging the whole run.
        stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Bashboard-Token: {token}\r\n\
             X-Bashboard-Pane: {pane}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        stream
    }

    #[test]
    fn ci_is_handed_off_not_answered_inline() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (ev_tx, ev_rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            serve(
                server,
                TOKEN,
                |ev| ev_tx.send(ev).unwrap(),
                |id| id == 5,
                |_| panic!("/ci must not reach the /cli path"),
                |req, body| tx.send((req, body)).unwrap(),
                |_| {},
            )
        });

        let mut pending = ci_send(addr, TOKEN, "5", r#"{"op":"status"}"#);
        let wait = std::time::Duration::from_secs(10);
        let (req, body) = rx.recv_timeout(wait).expect("/ci was not handed off");
        assert_eq!(body, br#"{"op":"status"}"#);
        // The /ci request is still open, yet the loop goes on answering hooks.
        assert!(raw_post(addr, TOKEN).starts_with("HTTP/1.1 204"));
        assert_eq!(ev_rx.recv_timeout(wait).unwrap().hook_event_name, "Stop");
        respond_json(req, 200, &serde_json::json!({ "ok": true }));
        let mut response = String::new();
        pending.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.to_ascii_lowercase().contains("content-type: application/json"));
        assert!(response.ends_with(r#"{"ok":true}"#), "{response}");

        let mut refused = String::new();
        ci_send(addr, "wrong!", "5", "{}").read_to_string(&mut refused).unwrap();
        assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
        assert!(refused.contains(r#"{"error":"#));
        let mut no_pane = String::new();
        ci_send(addr, TOKEN, "9", "{}").read_to_string(&mut no_pane).unwrap();
        assert!(no_pane.starts_with("HTTP/1.1 404"), "{no_pane}");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn size_is_admitted_and_handed_off_like_ci() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            serve(
                server,
                TOKEN,
                |_| {},
                |id| id == 5,
                |_| panic!("/size must not reach the /cli path"),
                |req, body| tx.send((req, body)).unwrap(),
                |_| {},
            )
        });
        let wait = std::time::Duration::from_secs(10);
        let mut pending = route_send(addr, "/size", TOKEN, "5", r#"{"cwd":"C:/r"}"#);
        let (req, body) = rx.recv_timeout(wait).expect("/size was not handed off");
        assert_eq!(route(&req), "/size");
        assert_eq!(body, br#"{"cwd":"C:/r"}"#);
        respond_json(req, 200, &serde_json::json!({ "threshold": 400 }));
        let mut response = String::new();
        pending.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");

        let mut refused = String::new();
        route_send(addr, "/size", "wrong!", "5", "{}").read_to_string(&mut refused).unwrap();
        assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
        assert!(refused.contains(r#"{"error":"#));
        let mut no_pane = String::new();
        route_send(addr, "/size", TOKEN, "9", "{}").read_to_string(&mut no_pane).unwrap();
        assert!(no_pane.starts_with("HTTP/1.1 404"), "{no_pane}");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn worktree_is_admitted_and_handed_off_like_ci() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            serve(
                server,
                TOKEN,
                |_| {},
                |id| id == 5,
                |_| panic!("/worktree must not reach the /cli path"),
                |req, body| tx.send((req, body)).unwrap(),
                |_| {},
            )
        });
        let wait = std::time::Duration::from_secs(10);
        let sent = r#"{"cwd":"C:/r","branch":"b","dryRun":true}"#;
        let mut pending = route_send(addr, "/worktree", TOKEN, " 5 ", sent);
        let (req, body) = rx.recv_timeout(wait).expect("/worktree was not handed off");
        assert_eq!(route(&req), "/worktree");
        assert_eq!(pane_of(&req), 5);
        assert_eq!(body, sent.as_bytes());
        respond_json(req, 200, &serde_json::json!({ "plan": {} }));
        let mut response = String::new();
        pending.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");

        let mut refused = String::new();
        route_send(addr, "/worktree", "wrong!", "5", "{}").read_to_string(&mut refused).unwrap();
        assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
        let mut no_pane = String::new();
        route_send(addr, "/worktree", TOKEN, "9", "{}").read_to_string(&mut no_pane).unwrap();
        assert!(no_pane.starts_with("HTTP/1.1 404"), "{no_pane}");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn db_is_admitted_and_handed_off_like_ci() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            serve(
                server,
                TOKEN,
                |_| {},
                |id| id == 5,
                |_| panic!("/db must not reach the /cli path"),
                |req, body| tx.send((req, body)).unwrap(),
                |_| {},
            )
        });
        let wait = std::time::Duration::from_secs(10);
        // Past `/ci`'s cap, which `/db` does not share.
        let sql = format!("select '{}'", "x".repeat(MAX_CI_BODY));
        let sent = serde_json::json!({ "op": "query", "connection": "c", "sql": sql, "format": "md" }).to_string();
        let mut pending = route_send(addr, "/db", TOKEN, "5", &sent);
        let (req, body) = rx.recv_timeout(wait).expect("/db was not handed off");
        assert_eq!(route(&req), "/db");
        assert_eq!(body, sent.as_bytes());
        respond_json(req, 200, &serde_json::json!({ "output": "", "truncated": false, "failed": false }));
        let mut response = String::new();
        pending.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");

        let mut refused = String::new();
        route_send(addr, "/db", "wrong!", "5", "{}").read_to_string(&mut refused).unwrap();
        assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
        assert!(refused.contains("bad Bashboard token"), "{refused}");
        let mut no_pane = String::new();
        route_send(addr, "/db", TOKEN, "9", "{}").read_to_string(&mut no_pane).unwrap();
        assert!(no_pane.starts_with("HTTP/1.1 404"), "{no_pane}");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn pane_is_admitted_and_handed_off_like_db() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            serve(
                server,
                TOKEN,
                |_| {},
                |id| id == 5,
                |_| panic!("/pane must not reach the /cli path"),
                |req, body| tx.send((req, body)).unwrap(),
                |_| {},
            )
        });
        let wait = std::time::Duration::from_secs(10);
        // Text piped to `bb term send -` can run past `/ci`'s cap.
        let text = "x".repeat(MAX_CI_BODY);
        let sent = serde_json::json!({ "op": "send", "pane": "p2", "text": text }).to_string();
        let mut pending = route_send(addr, "/pane", TOKEN, "5", &sent);
        let (req, body) = rx.recv_timeout(wait).expect("/pane was not handed off");
        assert_eq!(route(&req), "/pane");
        // The caller is the pty the admitted header names, not anything in the body.
        assert_eq!(pane_of(&req), 5);
        assert_eq!(body, sent.as_bytes());
        respond_json(req, 200, &serde_json::json!({ "sent": { "id": "p2" } }));
        let mut response = String::new();
        pending.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");

        let mut refused = String::new();
        route_send(addr, "/pane", "wrong!", "5", "{}").read_to_string(&mut refused).unwrap();
        assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
        // A pane id that is not a live pty never reaches the handler.
        let mut no_pane = String::new();
        route_send(addr, "/pane", TOKEN, "9", "{}").read_to_string(&mut no_pane).unwrap();
        assert!(no_pane.starts_with("HTTP/1.1 404"), "{no_pane}");
        assert!(rx.try_recv().is_err());
    }

    fn send_head(addr: std::net::SocketAddr, head: &str) -> TcpStream {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        stream.write_all(head.as_bytes()).unwrap();
        stream
    }

    fn read_all(mut stream: TcpStream) -> String {
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response);
        response
    }

    #[test]
    fn huge_declared_lengths_are_refused_unread() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || serve(server, TOKEN, |ev| tx.send(ev).unwrap(), |id| id == 5, |_| {}, |_, _| {}, |_| {}));
        // 16 TiB: buffering or zero-filling it would abort the process.
        let huge = 17_592_186_044_416u64;
        let head = |path: &str, token: &str| {
            format!(
                "POST {path} HTTP/1.1\r\nHost: a\r\nX-Bashboard-Token: {token}\r\nX-Bashboard-Pane: 5\r\n\
                 Content-Length: {huge}\r\n\r\n"
            )
        };
        assert!(read_all(send_head(addr, &head("/hook", TOKEN))).starts_with("HTTP/1.1 413"));
        assert!(read_all(send_head(addr, &head("/hook", "wrong!"))).starts_with("HTTP/1.1 403"));
        assert!(read_all(send_head(addr, &head("/nowhere", TOKEN))).starts_with("HTTP/1.1 404"));
        assert!(read_all(send_head(addr, &head("/cli", TOKEN))).starts_with("HTTP/1.1 413"));
        let ci = read_all(send_head(addr, &head("/ci", TOKEN)));
        assert!(ci.starts_with("HTTP/1.1 413"), "{ci}");
        assert!(ci.contains(r#"{"error":"request body too large"}"#), "{ci}");
        let db = read_all(send_head(addr, &head("/db", TOKEN)));
        assert!(db.starts_with("HTTP/1.1 413"), "{db}");
        assert!(db.contains(r#"{"error":"request body too large"}"#), "{db}");
        assert!(read_all(send_head(addr, &head("/pane", TOKEN))).starts_with("HTTP/1.1 413"));
        let chunked = "POST /hook HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert!(read_all(send_head(addr, chunked)).starts_with("HTTP/1.1 411"));
        // The receiver is still up.
        assert!(raw_post(addr, TOKEN).starts_with("HTTP/1.1 204"));
        assert_eq!(rx.recv().unwrap().hook_event_name, "Stop");
    }

    #[test]
    fn a_stalled_body_does_not_hold_up_other_requests() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || serve(server, TOKEN, |ev| tx.send(ev).unwrap(), |_| false, |_| {}, |_, _| {}, |_| {}));
        // Admitted headers and then a body that never comes, beside a head that never ends.
        let _stalled = send_head(
            addr,
            &format!("POST /hook HTTP/1.1\r\nHost: a\r\nX-Bashboard-Token: {TOKEN}\r\nContent-Length: 4096\r\n\r\n{{"),
        );
        let _half_head = send_head(addr, "POST /hook HTTP/1.1\r\nHost: a\r\n");
        let started = std::time::Instant::now();
        assert!(raw_post(addr, TOKEN).starts_with("HTTP/1.1 204"));
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap().hook_event_name, "Stop");
        assert!(started.elapsed() < READ_DEADLINE);
    }

    #[test]
    fn a_body_split_across_writes_is_read_whole() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || serve(server, TOKEN, |ev| tx.send(ev).unwrap(), |_| false, |_| {}, |_, _| {}, |_| {}));
        let body = format!(r#"{{"session_id":"s1","hook_event_name":"Stop","pad":"{}"}}"#, "x".repeat(4000));
        let (first, rest) = body.split_at(10);
        let mut stream = send_head(
            addr,
            &format!(
                "POST /hook HTTP/1.1\r\nHost: a\r\nX-Bashboard-Token: {TOKEN}\r\nContent-Length: {}\r\n\r\n{first}",
                body.len()
            ),
        );
        thread::sleep(std::time::Duration::from_millis(100));
        stream.write_all(rest.as_bytes()).unwrap();
        assert!(read_all(stream).starts_with("HTTP/1.1 204"));
        assert_eq!(rx.recv().unwrap().hook_event_name, "Stop");
    }

    #[test]
    fn expect_continue_gets_its_interim_answer() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || serve(server, TOKEN, |ev| tx.send(ev).unwrap(), |_| false, |_| {}, |_, _| {}, |_| {}));
        let body = r#"{"session_id":"s1","hook_event_name":"Stop"}"#;
        let mut stream = send_head(
            addr,
            &format!(
                "POST /hook HTTP/1.1\r\nHost: a\r\nX-Bashboard-Token: {TOKEN}\r\nExpect: 100-continue\r\n\
                 Content-Length: {}\r\n\r\n",
                body.len()
            ),
        );
        let mut interim = [0u8; 25];
        stream.read_exact(&mut interim).unwrap();
        assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
        stream.write_all(body.as_bytes()).unwrap();
        assert!(read_all(stream).starts_with("HTTP/1.1 204"));
        assert_eq!(rx.recv().unwrap().hook_event_name, "Stop");

        // A rejected head gets its final answer, not an invitation to send the body.
        let refused = read_all(send_head(
            addr,
            "POST /hook HTTP/1.1\r\nHost: a\r\nX-Bashboard-Token: wrong!\r\nExpect: 100-continue\r\nContent-Length: 9\r\n\r\n",
        ));
        assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
    }
}
