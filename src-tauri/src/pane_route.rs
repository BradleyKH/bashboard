//! `POST /pane` on the loopback receiver, for `bb panes`, `bb term read`, `bb term send`,
//! `bb ship pr`, `bb containers logs`, `bb scratch`, and `bb browse --shot` (docs/design/app.md
//! section 3.37). Admitted and threaded like `/db` (see `hooks::init`), so the calling pane is the pty the `X-Bashboard-Pane` header names, which admission checked is live;
//! nothing in the body can claim to be another pane.
//!
//! - `list` answers 200 `{ panes, caller }`: every pane from the registry, and the id of the
//!   calling pane, or null when the page has not reported it yet.
//! - `read { pane, lines }` answers 200 `{ id, text }`: the last `lines` lines (default 200, at
//!   most 2000) of a terminal's output as the terminal shows it, redraws applied and escapes
//!   dropped (see `screen`).
//! - `send { pane, text, enter }` types `text` into a terminal, then Enter unless `enter` is
//!   false, and answers 200 `{ sent: { id } }`.
//! - `shipPr { number, cwd }` shows pull request `number` of `cwd`'s repo in its Ship pane and
//!   answers 200 `{ pull: { number, title, state } }`, or the page's reason it could not.
//! - `containerLogs { container }` resolves a container by id, name, or keywords, opens its logs
//!   in the Containers pane, and answers 200 `{ container: { engine, id, name } }`.
//!
//! - `scratch { text, to, new, title, collapsed, tab }` writes `text` into a scratch pad: the pad
//!   `to` names (by id, name, or keywords), else the focused empty pad of the active tab, else a
//!   new one (`new`, `collapsed`, and `tab` always open a new pad). `title` names the pad. It
//!   answers 200 `{ pad: { id, title, created, wrote } }`.
//! - `shot { url, pane, tab, cwd }` captures a Local Browser pane's page to a PNG and answers
//!   200 `{ shot: { id, path, loaded } }`, `loaded` false when the page was still loading at the
//!   deadline. A `url` (read against `cwd`, as `bb browse` reads it) always opens a new pane,
//!   since a reused one reads as loaded until its new page starts; `tab` puts it in a tab of its
//!   own. Otherwise `pane` names an open Local Browser pane, and without it the newest one is
//!   taken. Windows only.
//!
//! `shipPr`, `containerLogs`, `scratch`, and `shot` with a `url` wait on the page through
//! `pane_reply`, since only the page knows what it opened or found; an op that waits answers 504
//! when the window does not reply.
//!
//! `read` and `send` take a terminal opened by a `bb` command, or one whose "Let agents read and
//! type here" the user turned on; `send` never types into a pane running a coding agent session;
//! and no pane reads or types into itself. The checks run here, not on the page, since the page
//! only reports the flags. A bad request is a 400 and a refusal a 403, each with `{ error }`. Sent
//! text and the pane argument are never repeated in an answer: an agent may put something
//! sensitive in either.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Map, Value};
use tauri::{AppHandle, Manager};

use crate::browser::{self, Shot};
use crate::cli::{self, CliAction, CliCommand};
use crate::containers::{self, Container, ContainersState};
use crate::files::{display, find_repo, normalize};
use crate::pane_registry;
use crate::pane_reply;
use crate::pane_resolve::{resolve, PaneEntry, PaneFilter};
use crate::pty::Ptys;

mod screen;

use screen::Geometry;

const DEFAULT_LINES: u32 = 200;
const MAX_LINES: u32 = 2000;
/// `ShipPane.showPull` may wait out two 15 second list loads (open, then every state); `bb`'s own
/// timeout is longer still, so it prints this side's answer rather than a dropped connection.
const SHIP_REPLY_WAIT: Duration = Duration::from_secs(40);
/// The Containers pane answers once its first snapshot is in, which takes one `docker ps`.
const CONTAINERS_REPLY_WAIT: Duration = Duration::from_secs(20);
/// A pad still loading its file takes the text once it has, which is quick.
const SCRATCH_REPLY_WAIT: Duration = Duration::from_secs(15);
/// The page opens a Local Browser pane at once; its page loads afterwards, within `SHOT_LOAD_WAIT`.
const BROWSE_REPLY_WAIT: Duration = Duration::from_secs(10);
/// How long a capture waits for the page to finish loading before taking it as it stands.
const SHOT_LOAD_WAIT: Duration = Duration::from_secs(20);

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum PaneRequest {
    List(ListRequest),
    Read(ReadRequest),
    Send(SendRequest),
    ShipPr(ShipPrRequest),
    ContainerLogs(ContainerLogsRequest),
    Scratch(ScratchRequest),
    Shot(ShotRequest),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListRequest {}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadRequest {
    pane: String,
    #[serde(default)]
    lines: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SendRequest {
    pane: String,
    text: String,
    #[serde(default = "yes")]
    enter: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ShipPrRequest {
    number: u32,
    /// The folder `bb` ran in, whose repo the pull request belongs to.
    cwd: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ContainerLogsRequest {
    container: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScratchRequest {
    #[serde(default)]
    text: String,
    /// The pad to append to, by id, name, or keywords.
    #[serde(default)]
    to: Option<String>,
    /// Open a new pad even when an empty one could take the text.
    #[serde(default)]
    new: bool,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    collapsed: bool,
    #[serde(default)]
    tab: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ShotRequest {
    /// A page to open in a new Local Browser pane and capture.
    #[serde(default)]
    url: Option<String>,
    /// The open Local Browser pane to capture, by id, name, or keywords.
    #[serde(default)]
    pane: Option<String>,
    #[serde(default)]
    tab: bool,
    /// The folder `bb` ran in, which a relative `.html` path is read from.
    cwd: String,
}

fn yes() -> bool {
    true
}

fn parse(body: &[u8]) -> Result<PaneRequest, String> {
    serde_json::from_slice(body).map_err(|e| body_error(&e))
}

/// serde's own message can quote a value (`invalid type: string "..."`), which may be the text
/// to send, so only the field names this route defines are ever repeated.
fn body_error(e: &serde_json::Error) -> String {
    let text = e.to_string();
    if let Some(rest) = text.strip_prefix("missing field `") {
        if let Some((field, _)) = rest.split_once('`') {
            return format!("invalid request body: missing field {field}");
        }
    }
    if text.starts_with("unknown field") {
        return "invalid request body: an unknown field".into();
    }
    if text.starts_with("unknown variant") || text.starts_with("missing field `op`") {
        return "invalid request body: op must be list, read, send, shipPr, containerLogs, scratch, or shot".into();
    }
    if e.is_syntax() || e.is_eof() {
        return "invalid request body: not JSON".into();
    }
    "invalid request body: a field has the wrong type".into()
}

fn error(code: u16, message: impl Into<String>) -> (u16, Value) {
    (code, json!({ "error": message.into() }))
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Access {
    Read,
    Send,
}

/// The pty to read or type into, once `target` passes every rule for `caller` (a pty id).
fn admit(target: &PaneEntry, caller: u32, access: Access) -> Result<u32, (u16, String)> {
    let Some(pty) = target.pty_id else {
        return Err((400, "That terminal has no running shell.".into()));
    };
    if pty == caller {
        return Err((400, "A pane cannot read or type into itself.".into()));
    }
    if !target.opened_by_cli && !target.agents_allowed {
        return Err((
            403,
            "That terminal is closed to agents; the user can turn on \"Let agents read and type here\" in its title strip menu."
                .into(),
        ));
    }
    if access == Access::Send && target.agent {
        return Err((
            403,
            "That terminal runs a coding agent session, and bb term send never types into one."
                .into(),
        ));
    }
    Ok(pty)
}

/// The last `n` lines of a pty's raw output as the terminal shows them (see `screen`), without
/// the blank lines a terminal leaves below its last output.
fn last_lines(raw: &[u8], geometry: Option<Geometry>, n: usize) -> String {
    let mut lines = screen::screen_lines(&String::from_utf8_lossy(raw), geometry);
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let start = lines.len().saturating_sub(n);
    lines[start..].join("
")
}

/// The calling pane's id in the registry, if the page has reported it.
fn caller_id(entries: &[PaneEntry], caller: u32) -> Option<String> {
    entries
        .iter()
        .find(|e| e.pty_id == Some(caller))
        .map(|e| e.id.clone())
}

fn terminal(entries: &[PaneEntry], query: &str) -> Result<PaneEntry, (u16, Value)> {
    resolve(entries, query, PaneFilter::Kind("terminal")).map_err(|msg| error(400, msg))
}

/// Answers one `/pane` request with a status and a JSON body. `pty_id` is the calling pane's pty.
pub fn handle(app: &AppHandle, pty_id: u32, body: &[u8]) -> (u16, Value) {
    let req = match parse(body) {
        Ok(r) => r,
        Err(msg) => return error(400, msg),
    };
    let ptys = app.state::<Ptys>();
    match req {
        PaneRequest::List(_) => {
            let entries = pane_registry::current(app);
            (
                200,
                json!({ "panes": entries, "caller": caller_id(&entries, pty_id) }),
            )
        }
        PaneRequest::Read(req) => read(&pane_registry::current(app), pty_id, req, |pty| {
            let (raw, from_start) = ptys.tail(pty)?;
            let (cols, rows) = ptys.size(pty)?;
            Ok((raw, Geometry { cols, rows, from_start }))
        }),
        PaneRequest::Send(req) => send(&pane_registry::current(app), pty_id, req, |pty, bytes| {
            ptys.write(pty, bytes)
        }),
        PaneRequest::ShipPr(req) => ship_pr(pty_id, req, |cmd| {
            pane_reply::ask(app, cmd, SHIP_REPLY_WAIT)
        }),
        PaneRequest::Scratch(req) => scratch(&pane_registry::current(app), pty_id, req, |cmd| {
            pane_reply::ask(app, cmd, SCRATCH_REPLY_WAIT)
        }),
        PaneRequest::Shot(req) => {
            if !cfg!(windows) {
                return error(400, browser::NOT_WINDOWS);
            }
            shot(
                &pane_registry::current(app),
                pty_id,
                req,
                |cmd| pane_reply::ask(app, cmd, BROWSE_REPLY_WAIT),
                |id| browser::capture_pane(app, id, SHOT_LOAD_WAIT),
            )
        }
        PaneRequest::ContainerLogs(req) => {
            let list = containers::snapshot_blocking(&app.state::<ContainersState>()).containers;
            container_logs(&list, pty_id, req, |cmd| {
                pane_reply::ask(app, cmd, CONTAINERS_REPLY_WAIT)
            })
        }
    }
}

/// The status and body for a page's answer: its message is a 400, as a refusal is, and no answer
/// at all a 504.
fn page_error(message: String) -> (u16, Value) {
    let code = if message == pane_reply::NO_ANSWER { 504 } else { 400 };
    error(code, message)
}

/// The command a `shipPr` request asks the page to run: the pull request in `cwd`'s repo.
fn ship_pull_command(pty_id: u32, req: &ShipPrRequest) -> Result<CliCommand, String> {
    if req.number == 0 {
        return Err("Pull request numbers start at 1.".into());
    }
    let cwd = normalize(&req.cwd).map_err(|_| "The working directory is not an absolute path.".to_string())?;
    if !cwd.is_dir() {
        return Err("The working directory does not exist.".into());
    }
    let info = find_repo(&display(&cwd))?;
    if !info.is_git {
        return Err("not a git repository".into());
    }
    Ok(CliCommand {
        pty_id,
        collapsed: false,
        tab: false,
        action: CliAction::ShipPull {
            root: info.root,
            number: req.number,
        },
    })
}

fn ship_pr(
    pty_id: u32,
    req: ShipPrRequest,
    ask: impl FnOnce(&CliCommand) -> Result<Map<String, Value>, String>,
) -> (u16, Value) {
    let cmd = match ship_pull_command(pty_id, &req) {
        Ok(c) => c,
        Err(msg) => return error(400, msg),
    };
    match ask(&cmd) {
        Ok(pull) => (200, json!({ "pull": pull })),
        Err(msg) => page_error(msg),
    }
}

fn container_logs(
    list: &[Container],
    pty_id: u32,
    req: ContainerLogsRequest,
    ask: impl FnOnce(&CliCommand) -> Result<Map<String, Value>, String>,
) -> (u16, Value) {
    let found = match containers::resolve_container(list, &req.container) {
        Ok(c) => c,
        Err(msg) => return error(400, msg),
    };
    let cmd = CliCommand {
        pty_id,
        collapsed: false,
        tab: false,
        action: CliAction::ContainerLogs {
            engine: found.engine,
            id: found.id.clone(),
        },
    };
    match ask(&cmd) {
        Ok(_) => (
            200,
            json!({ "container": { "engine": found.engine, "id": found.id, "name": found.name } }),
        ),
        Err(msg) => page_error(msg),
    }
}

/// The empty pad `bb scratch` reuses: the focused one first, in the active tab. A collapsed pad
/// is out of sight, so text written there would go unseen.
fn default_pad(entries: &[PaneEntry]) -> Option<&PaneEntry> {
    entries
        .iter()
        .filter(|e| e.kind == "scratch" && e.in_active_tab && e.scratch_empty && !e.collapsed)
        .min_by_key(|e| !e.focused)
}

/// The command a `scratch` request asks the page to run, or the reason it cannot be one.
fn scratch_command(
    entries: &[PaneEntry],
    pty_id: u32,
    req: ScratchRequest,
) -> Result<CliCommand, (u16, Value)> {
    if req.to.is_some() && req.new {
        return Err(error(400, "--to and --new cannot be combined."));
    }
    if req.to.is_some() && (req.tab || req.collapsed) {
        return Err(error(
            400,
            "--tab and --collapsed place a new pad, so they do not combine with --to.",
        ));
    }
    if req.tab && req.collapsed {
        return Err(error(400, "--collapsed and --tab cannot be combined."));
    }
    let title = req.title.as_deref().map(str::trim);
    if title == Some("") {
        return Err(error(400, "--title needs a name."));
    }
    if req.text.is_empty() && req.to.is_some() && title.is_none() {
        return Err(error(400, "Nothing to write: the text is empty."));
    }
    let target = match &req.to {
        Some(query) => Some(
            resolve(entries, query, PaneFilter::Kind("scratch"))
                .map_err(|msg| error(400, msg))?
                .id,
        ),
        // A flag that says where a new pad goes is a request for one.
        None if req.new || req.tab || req.collapsed => None,
        None => default_pad(entries).map(|e| e.id.clone()),
    };
    Ok(CliCommand {
        pty_id,
        collapsed: req.collapsed,
        tab: req.tab,
        action: CliAction::Scratch {
            text: req.text,
            to: target,
            title: title.map(str::to_string),
        },
    })
}

fn scratch(
    entries: &[PaneEntry],
    pty_id: u32,
    req: ScratchRequest,
    ask: impl FnOnce(&CliCommand) -> Result<Map<String, Value>, String>,
) -> (u16, Value) {
    let cmd = match scratch_command(entries, pty_id, req) {
        Ok(c) => c,
        Err(e) => return e,
    };
    match ask(&cmd) {
        Ok(pad) => (200, json!({ "pad": pad })),
        Err(msg) => page_error(msg),
    }
}

/// The newest Local Browser pane: the highest `v<n>`, since ids count up as panes open.
fn newest_browser(entries: &[PaneEntry]) -> Option<&PaneEntry> {
    entries
        .iter()
        .filter(|e| e.kind == "browser")
        .max_by_key(|e| e.id.strip_prefix('v').and_then(|n| n.parse::<u64>().ok()))
}

/// The pane a `shot` request captures: one the page opens on `url`, else an open one.
fn shot_target(
    entries: &[PaneEntry],
    pty_id: u32,
    req: ShotRequest,
    ask: impl FnOnce(&CliCommand) -> Result<Map<String, Value>, String>,
) -> Result<String, (u16, Value)> {
    let Some(url) = req.url else {
        if req.tab {
            return Err(error(400, "--tab places a new pane, so it needs a URL."));
        }
        return match &req.pane {
            Some(query) => resolve(entries, query, PaneFilter::Kind("browser"))
                .map(|e| e.id)
                .map_err(|msg| error(400, msg)),
            None => newest_browser(entries)
                .map(|e| e.id.clone())
                .ok_or_else(|| error(400, "No Local Browser pane is open; give a URL to open one.")),
        };
    };
    if req.pane.is_some() {
        return Err(error(400, "--pane names an open pane, so it does not combine with a URL."));
    }
    let url = cli::browse_url(&req.cwd, &url).map_err(|msg| error(400, msg))?;
    let cmd = CliCommand {
        pty_id,
        collapsed: false,
        tab: req.tab,
        action: CliAction::Browse { url: Some(url) },
    };
    let opened = ask(&cmd).map_err(page_error)?;
    opened
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| error(400, "The Bashboard window did not say which pane it opened."))
}

fn shot(
    entries: &[PaneEntry],
    pty_id: u32,
    req: ShotRequest,
    ask: impl FnOnce(&CliCommand) -> Result<Map<String, Value>, String>,
    capture: impl FnOnce(&str) -> Result<Shot, String>,
) -> (u16, Value) {
    let id = match shot_target(entries, pty_id, req, ask) {
        Ok(id) => id,
        Err(e) => return e,
    };
    match capture(&id) {
        Ok(shot) => (
            200,
            json!({ "shot": { "id": id, "path": display(&shot.path), "loaded": shot.loaded } }),
        ),
        Err(msg) => error(400, msg),
    }
}

fn read(
    entries: &[PaneEntry],
    caller: u32,
    req: ReadRequest,
    tail: impl Fn(u32) -> Result<(Vec<u8>, Geometry), String>,
) -> (u16, Value) {
    let target = match terminal(entries, &req.pane) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let pty = match admit(&target, caller, Access::Read) {
        Ok(p) => p,
        Err((code, msg)) => return error(code, msg),
    };
    let lines = req.lines.unwrap_or(DEFAULT_LINES).clamp(1, MAX_LINES);
    match tail(pty) {
        Ok((raw, geometry)) => (
            200,
            json!({ "id": target.id, "text": last_lines(&raw, Some(geometry), lines as usize) }),
        ),
        Err(_) => error(400, "That terminal's shell has exited."),
    }
}

fn send(
    entries: &[PaneEntry],
    caller: u32,
    req: SendRequest,
    write: impl Fn(u32, &[u8]) -> Result<(), String>,
) -> (u16, Value) {
    if req.text.is_empty() && !req.enter {
        return error(
            400,
            "Nothing to send: the text is empty and --no-enter was given.",
        );
    }
    let target = match terminal(entries, &req.pane) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let pty = match admit(&target, caller, Access::Send) {
        Ok(p) => p,
        Err((code, msg)) => return error(code, msg),
    };
    // Enter goes as its own write, so a program that reads a burst of input as a paste still
    // sees it as the key.
    let mut result = if req.text.is_empty() {
        Ok(())
    } else {
        write(pty, req.text.as_bytes())
    };
    if result.is_ok() && req.enter {
        result = write(pty, b"\r");
    }
    match result {
        Ok(()) => (200, json!({ "sent": { "id": target.id } })),
        Err(_) => error(
            400,
            "Could not type into that terminal; its shell may have exited.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const SECRET: &str = "hunter2-secret";
    const WIDE: Geometry = Geometry { cols: 200, rows: 50, from_start: true };

    fn term(id: &str, pty: u32) -> PaneEntry {
        PaneEntry {
            id: id.into(),
            kind: "terminal".into(),
            tab: "Main".into(),
            title: format!("shell {id}"),
            pty_id: Some(pty),
            in_active_tab: true,
            ..Default::default()
        }
    }

    /// p1 is the caller; p2 was opened by `bb`; p3 has the toggle on; p4 has neither; p5 runs an
    /// agent with the toggle on; v1 is a scratch pad; p6 has no shell yet.
    fn panes() -> Vec<PaneEntry> {
        let mut cli = term("p2", 2);
        cli.opened_by_cli = true;
        cli.name = Some("pinger".into());
        let mut allowed = term("p3", 3);
        allowed.agents_allowed = true;
        allowed.name = Some("allowed".into());
        let mut closed = term("p4", 4);
        closed.name = Some("closed".into());
        let mut agent = term("p5", 5);
        agent.agents_allowed = true;
        agent.agent = true;
        let pad = PaneEntry {
            id: "v1".into(),
            kind: "scratch".into(),
            ..Default::default()
        };
        let mut unstarted = term("p6", 0);
        unstarted.pty_id = None;
        unstarted.opened_by_cli = true;
        vec![term("p1", 1), cli, allowed, closed, agent, pad, unstarted]
    }

    fn read_req(pane: &str, lines: Option<u32>) -> ReadRequest {
        ReadRequest {
            pane: pane.into(),
            lines,
        }
    }

    fn send_req(pane: &str, text: &str, enter: bool) -> SendRequest {
        SendRequest {
            pane: pane.into(),
            text: text.into(),
            enter,
        }
    }

    fn do_read(pane: &str) -> (u16, Value) {
        read(&panes(), 1, read_req(pane, None), |_| {
            Ok((b"one\r\ntwo\r\n".to_vec(), WIDE))
        })
    }

    /// Sends and records each write; returns the answer and the writes.
    fn do_send(pane: &str, text: &str, enter: bool) -> (u16, Value, Vec<(u32, Vec<u8>)>) {
        let writes = RefCell::new(Vec::new());
        let (code, json) = send(&panes(), 1, send_req(pane, text, enter), |pty, bytes| {
            writes.borrow_mut().push((pty, bytes.to_vec()));
            Ok(())
        });
        (code, json, writes.into_inner())
    }

    fn err(json: &Value) -> &str {
        json["error"].as_str().unwrap_or_default()
    }

    #[test]
    fn parses_each_op() {
        assert!(matches!(
            parse(br#"{"op":"list"}"#),
            Ok(PaneRequest::List(_))
        ));
        match parse(br#"{"op":"read","pane":"p2","lines":50}"#) {
            Ok(PaneRequest::Read(r)) => assert_eq!((r.pane.as_str(), r.lines), ("p2", Some(50))),
            other => panic!("{other:?}"),
        }
        match parse(br#"{"op":"send","pane":"p2","text":"ls"}"#) {
            Ok(PaneRequest::Send(r)) => assert!(r.enter && r.text == "ls"),
            other => panic!("{other:?}"),
        }
        match parse(br#"{"op":"send","pane":"p2","text":"ls","enter":false}"#) {
            Ok(PaneRequest::Send(r)) => assert!(!r.enter),
            other => panic!("{other:?}"),
        }
        match parse(br#"{"op":"shipPr","number":12,"cwd":"C:\r"}"#) {
            Ok(PaneRequest::ShipPr(r)) => assert_eq!((r.number, r.cwd.as_str()), (12, "C:\r")),
            other => panic!("{other:?}"),
        }
        match parse(br#"{"op":"containerLogs","container":"api"}"#) {
            Ok(PaneRequest::ContainerLogs(r)) => assert_eq!(r.container, "api"),
            other => panic!("{other:?}"),
        }
        match parse(br#"{"op":"scratch","text":"hi"}"#) {
            Ok(PaneRequest::Scratch(r)) => {
                assert_eq!(r.text, "hi");
                assert!(r.to.is_none() && !r.new && r.title.is_none() && !r.tab && !r.collapsed);
            }
            other => panic!("{other:?}"),
        }
        match parse(br#"{"op":"scratch","to":"draft","new":false,"title":"T","collapsed":true}"#) {
            Ok(PaneRequest::Scratch(r)) => {
                assert_eq!((r.to.as_deref(), r.title.as_deref(), r.collapsed), (Some("draft"), Some("T"), true));
            }
            other => panic!("{other:?}"),
        }
        assert!(parse(br#"{"op":"scratch","text":"x","extra":1}"#).is_err());
        assert_eq!(
            parse(br#"{"op":"shipPr","number":-1,"cwd":"C:\r"}"#).unwrap_err(),
            "invalid request body: a field has the wrong type"
        );
        match parse(br#"{"op":"shot","url":"5173","tab":true,"cwd":"C:\r"}"#) {
            Ok(PaneRequest::Shot(r)) => {
                assert_eq!((r.url.as_deref(), r.pane.as_deref(), r.tab), (Some("5173"), None, true));
            }
            other => panic!("{other:?}"),
        }
        match parse(br#"{"op":"shot","pane":"docs","cwd":"C:\r"}"#) {
            Ok(PaneRequest::Shot(r)) => assert!(r.url.is_none() && r.pane.as_deref() == Some("docs") && !r.tab),
            other => panic!("{other:?}"),
        }
        assert!(parse(br#"{"op":"shot","cwd":"C:\r","collapsed":true}"#).is_err());
        assert!(parse(br#"{"op":"frob"}"#).unwrap_err().contains("scratch, or shot"));
    }

    #[test]
    fn bad_bodies_never_echo_their_values() {
        for body in [
            format!(r#"{{"op":"send","pane":"p2","text":7,"enter":"{SECRET}"}}"#),
            format!(r#"{{"op":"send","pane":"p2","text":"{SECRET}","extra":1}}"#),
            format!(r#"{{"op":"{SECRET}"}}"#),
            format!(r#"{{"op":"send","pane":"p2","text":"{SECRET}""#),
            format!(r#"{{"op":"read","pane":["{SECRET}"]}}"#),
            r#"{"pane":"p2"}"#.to_string(),
        ] {
            let e = parse(body.as_bytes()).unwrap_err();
            assert!(e.starts_with("invalid request body"), "{e}");
            assert!(!e.contains(SECRET), "{e}");
        }
        assert_eq!(
            parse(br#"{"op":"send","pane":"p2"}"#).unwrap_err(),
            "invalid request body: missing field text"
        );
    }

    #[test]
    fn reads_a_terminal_opened_by_bb_or_allowed_by_the_user() {
        let (code, json) = do_read("p2");
        assert_eq!(code, 200, "{json}");
        assert_eq!(json, json!({ "id": "p2", "text": "one\ntwo" }));
        assert_eq!(do_read("allowed").0, 200);
        // An agent pane may be read, only not typed into.
        assert_eq!(do_read("p5").0, 200);
    }

    #[test]
    fn refuses_a_terminal_the_user_has_not_opened_to_agents() {
        let (code, json) = do_read("closed");
        assert_eq!(code, 403);
        assert!(
            err(&json).contains("Let agents read and type here"),
            "{json}"
        );
        let (code, _, writes) = do_send("p4", SECRET, true);
        assert_eq!(code, 403);
        assert!(writes.is_empty());
    }

    #[test]
    fn a_pane_cannot_read_or_type_into_itself() {
        let (code, json) = do_read("p1");
        assert_eq!(code, 400);
        assert!(err(&json).contains("itself"), "{json}");
        // Even when the caller's own pane is open to agents.
        let mut entries = panes();
        entries[0].opened_by_cli = true;
        let (code, _) = send(&entries, 1, send_req("p1", "ls", true), |_, _| {
            panic!("wrote to itself")
        });
        assert_eq!(code, 400);
    }

    #[test]
    fn never_types_into_an_agent_session() {
        let (code, json, writes) = do_send("p5", SECRET, true);
        assert_eq!(code, 403);
        assert!(err(&json).contains("coding agent"), "{json}");
        assert!(writes.is_empty());
        // Not even a bb-opened terminal once an agent runs in it.
        let mut entries = panes();
        entries[1].agent = true;
        let (code, _) = send(&entries, 1, send_req("p2", "ls", true), |_, _| {
            panic!("typed into an agent")
        });
        assert_eq!(code, 403);
    }

    #[test]
    fn sends_text_then_enter() {
        let (code, json, writes) = do_send("pinger", "echo hi", true);
        assert_eq!(code, 200, "{json}");
        assert_eq!(json, json!({ "sent": { "id": "p2" } }));
        assert_eq!(writes, vec![(2, b"echo hi".to_vec()), (2, b"\r".to_vec())]);
        let (_, _, writes) = do_send("p3", "q", false);
        assert_eq!(writes, vec![(3, b"q".to_vec())]);
        let (_, _, writes) = do_send("p3", "", true);
        assert_eq!(writes, vec![(3, b"\r".to_vec())]);
        let (code, _, writes) = do_send("p3", "", false);
        assert_eq!(code, 400);
        assert!(writes.is_empty());
    }

    #[test]
    fn only_terminals_with_a_shell_are_targets() {
        let (code, json) = do_read("v1");
        assert_eq!(code, 400);
        assert!(err(&json).contains("not a terminal pane"), "{json}");
        let (code, json) = do_read("p6");
        assert_eq!(code, 400);
        assert!(err(&json).contains("no running shell"), "{json}");
    }

    #[test]
    fn errors_never_repeat_the_text_or_the_pane_argument() {
        let failing = |_: u32, _: &[u8]| Err(format!("pipe closed while writing {SECRET}"));
        let mut answers = vec![
            do_send("p4", SECRET, true).1,
            do_send("p5", SECRET, true).1,
            do_send("p1", SECRET, true).1,
            do_send(SECRET, "ls", true).1,
            do_read(SECRET).1,
            send(&panes(), 1, send_req("p2", SECRET, true), failing).1,
            read(&panes(), 1, read_req("p2", None), |_| Err(SECRET.into())).1,
        ];
        answers.push(do_send(&format!("{SECRET} pane"), SECRET, true).1);
        for json in answers {
            let text = json.to_string();
            assert!(json.get("error").is_some(), "{text}");
            assert!(!text.contains(SECRET), "{text}");
        }
    }

    #[test]
    fn read_takes_the_last_lines_within_bounds() {
        let raw: Vec<u8> = (1..=3000)
            .map(|i| format!("line {i}\r\n"))
            .collect::<String>()
            .into_bytes();
        let entries = panes();
        let text = |lines| {
            read(&entries, 1, read_req("p2", lines), |_| Ok((raw.clone(), WIDE))).1["text"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(text(None).lines().count(), 200);
        assert!(text(None).ends_with("line 3000"));
        assert_eq!(text(Some(3)), "line 2998\nline 2999\nline 3000");
        assert_eq!(text(Some(9999)).lines().count(), 2000);
        assert_eq!(text(Some(0)), "line 3000");
    }

    #[test]
    fn lines_apply_carriage_returns_and_drop_escapes() {
        let raw = b"\x1b[32mgreen\x1b[0m\r\nprogress 10%\rprogress 100%\r\nabcdef\rXY\r\n\x1b]0;title\x07bell\x07\r\n\r\n\r\n";
        assert_eq!(last_lines(raw, None, 10), "green\nprogress 100%\nXYcdef\nbell");
        assert_eq!(last_lines(b"", None, 10), "");
        assert_eq!(last_lines(b"a\tb  \r\n", None, 10), "a\tb");
        // A PSReadLine repaint moves back over the line rather than starting a new one.
        let repaint = b"PS> echo hi-ordi\x1b[1;5Hecho hi-ordinary\x1b[K\r\nhi-ordinary\r\n";
        assert_eq!(last_lines(repaint, None, 10), "PS> echo hi-ordinary\nhi-ordinary");
    }

    #[test]
    fn list_marks_the_caller() {
        assert_eq!(caller_id(&panes(), 3), Some("p3".into()));
        assert_eq!(caller_id(&panes(), 99), None);
    }

    fn temp_repo(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bashboard-pane-route-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        dir
    }

    fn ship_req(number: u32, cwd: &std::path::Path) -> ShipPrRequest {
        ShipPrRequest {
            number,
            cwd: display(cwd),
        }
    }

    #[test]
    fn ship_pr_asks_the_page_for_the_repo_and_passes_its_answer() {
        let dir = temp_repo("ship");
        let root = display(&normalize(&display(&dir)).unwrap());
        let mut asked = None;
        let (code, json) = ship_pr(3, ship_req(12, &dir.join("src")), |cmd| {
            asked = Some(cmd.clone());
            Ok(json!({ "number": 12, "title": "Fix it", "state": "open" })
                .as_object()
                .unwrap()
                .clone())
        });
        assert_eq!(code, 200, "{json}");
        assert_eq!(json, json!({ "pull": { "number": 12, "title": "Fix it", "state": "open" } }));
        let cmd = asked.unwrap();
        assert_eq!(cmd.pty_id, 3);
        assert_eq!(cmd.action, CliAction::ShipPull { root, number: 12 });

        let (code, json) = ship_pr(3, ship_req(9999, &dir), |_| {
            Err("Pull request #9999 is not in the 50 most recent pull requests.".into())
        });
        assert_eq!(code, 400);
        assert!(err(&json).contains("50 most recent"), "{json}");
        let (code, json) = ship_pr(3, ship_req(1, &dir), |_| Err(pane_reply::NO_ANSWER.into()));
        assert_eq!(code, 504);
        assert_eq!(err(&json), pane_reply::NO_ANSWER);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ship_pr_refuses_before_asking_the_page() {
        let dir = temp_repo("ship-bad");
        let never = |_: &CliCommand| -> Result<Map<String, Value>, String> { panic!("asked the page") };
        assert_eq!(ship_pr(3, ship_req(0, &dir), never).0, 400);
        assert_eq!(ship_pr(3, ship_req(1, &dir.join("missing")), never).0, 400);
        let relative = ShipPrRequest {
            number: 1,
            cwd: "src".into(),
        };
        assert_eq!(ship_pr(3, relative, never).0, 400);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn container(id: &str, name: &str) -> Container {
        Container {
            engine: crate::containers::Engine::Docker,
            id: id.into(),
            name: name.into(),
            image: "img".into(),
            state: crate::containers::ContainerState::Running,
            status_text: "Up".into(),
            ports: Vec::new(),
            project: None,
            service: None,
            working_dir: None,
        }
    }

    #[test]
    fn container_logs_resolves_then_asks_the_page() {
        let list = vec![container("aaa111", "api"), container("bbb222", "redis")];
        let mut asked = None;
        let (code, json) = container_logs(
            &list,
            5,
            ContainerLogsRequest {
                container: "redis".into(),
            },
            |cmd| {
                asked = Some(cmd.action.clone());
                Ok(Map::new())
            },
        );
        assert_eq!(code, 200, "{json}");
        assert_eq!(
            json,
            json!({ "container": { "engine": "docker", "id": "bbb222", "name": "redis" } })
        );
        assert_eq!(
            asked,
            Some(CliAction::ContainerLogs {
                engine: crate::containers::Engine::Docker,
                id: "bbb222".into()
            })
        );
        let (code, json) = container_logs(
            &list,
            5,
            ContainerLogsRequest {
                container: "api".into(),
            },
            |_| Err("The Containers pane does not list that container.".into()),
        );
        assert_eq!(code, 400);
        assert!(err(&json).contains("does not list"), "{json}");
    }

    #[test]
    fn container_logs_answers_a_miss_without_the_page_or_the_query() {
        let list = vec![container("aaa111", "api")];
        let never = |_: &CliCommand| -> Result<Map<String, Value>, String> { panic!("asked the page") };
        let (code, json) = container_logs(
            &list,
            5,
            ContainerLogsRequest {
                container: SECRET.into(),
            },
            never,
        );
        assert_eq!(code, 400);
        assert!(!json.to_string().contains(SECRET), "{json}");
        let (code, _) = container_logs(
            &[],
            5,
            ContainerLogsRequest {
                container: "api".into(),
            },
            never,
        );
        assert_eq!(code, 400);
    }

    fn pad(id: &str, tab_active: bool) -> PaneEntry {
        PaneEntry {
            id: id.into(),
            kind: "scratch".into(),
            tab: "Main".into(),
            title: "Scratch".into(),
            in_active_tab: tab_active,
            ..Default::default()
        }
    }

    fn empty_pad(id: &str) -> PaneEntry {
        PaneEntry {
            scratch_empty: true,
            ..pad(id, true)
        }
    }

    fn scratch_req(text: &str) -> ScratchRequest {
        ScratchRequest {
            text: text.into(),
            to: None,
            new: false,
            title: None,
            collapsed: false,
            tab: false,
        }
    }

    /// Runs a `scratch` request, returning the answer and the command the page was asked to run.
    fn do_scratch(
        entries: &[PaneEntry],
        req: ScratchRequest,
    ) -> ((u16, Value), Option<CliCommand>) {
        let mut asked = None;
        let out = scratch(entries, 7, req, |cmd| {
            asked = Some(cmd.clone());
            Ok(json!({ "id": "v9", "title": "T", "created": false, "wrote": true })
                .as_object()
                .unwrap()
                .clone())
        });
        (out, asked)
    }

    fn scratch_action(cmd: &CliCommand) -> (&str, Option<&str>, Option<&str>) {
        match &cmd.action {
            CliAction::Scratch { text, to, title } => (text, to.as_deref(), title.as_deref()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn scratch_with_no_target_reuses_the_focused_empty_pad_of_the_active_tab() {
        let mut focused = empty_pad("v3");
        focused.focused = true;
        let mut collapsed = empty_pad("v4");
        collapsed.collapsed = true;
        let mut elsewhere = empty_pad("v5");
        elsewhere.in_active_tab = false;
        let mut full = pad("v6", true);
        full.focused = true;
        let entries = vec![full, elsewhere, collapsed, empty_pad("v2"), focused, term("p1", 1)];
        let ((code, json), asked) = do_scratch(&entries, scratch_req("hi"));
        assert_eq!(code, 200, "{json}");
        assert_eq!(json, json!({ "pad": { "id": "v9", "title": "T", "created": false, "wrote": true } }));
        let cmd = asked.unwrap();
        assert_eq!(cmd.pty_id, 7);
        assert_eq!(scratch_action(&cmd), ("hi", Some("v3"), None));
        // The first one when none has focus.
        let entries = vec![empty_pad("v2"), empty_pad("v8")];
        assert_eq!(scratch_action(&do_scratch(&entries, scratch_req("hi")).1.unwrap()).1, Some("v2"));
    }

    #[test]
    fn scratch_opens_a_new_pad_when_no_empty_one_can_take_it() {
        let mut elsewhere = empty_pad("v5");
        elsewhere.in_active_tab = false;
        let mut collapsed = empty_pad("v4");
        collapsed.collapsed = true;
        for entries in [vec![], vec![pad("v1", true), elsewhere, collapsed]] {
            let (_, asked) = do_scratch(&entries, scratch_req("hi"));
            assert_eq!(scratch_action(&asked.unwrap()), ("hi", None, None));
        }
    }

    #[test]
    fn scratch_new_and_placement_flags_open_a_new_pad_beside_an_empty_one() {
        let entries = vec![empty_pad("v2")];
        let mut req = scratch_req("hi");
        req.new = true;
        req.title = Some("  Draft email ".into());
        let cmd = do_scratch(&entries, req).1.unwrap();
        assert_eq!(scratch_action(&cmd), ("hi", None, Some("Draft email")));
        let mut req = scratch_req("hi");
        req.tab = true;
        let cmd = do_scratch(&entries, req).1.unwrap();
        assert!(cmd.tab && !cmd.collapsed);
        assert_eq!(scratch_action(&cmd).1, None);
        let mut req = scratch_req("hi");
        req.collapsed = true;
        let cmd = do_scratch(&entries, req).1.unwrap();
        assert!(cmd.collapsed && !cmd.tab);
        assert_eq!(scratch_action(&cmd).1, None);
    }

    #[test]
    fn scratch_to_resolves_a_pad_by_id_name_or_keywords() {
        let mut named = pad("v2", false);
        named.name = Some("Draft email".into());
        let entries = vec![pad("v1", true), named, term("p1", 1)];
        for query in ["v2", "draft email", "draft"] {
            let mut req = scratch_req("P.S.");
            req.to = Some(query.into());
            let ((code, json), asked) = do_scratch(&entries, req);
            assert_eq!(code, 200, "{query}: {json}");
            assert_eq!(scratch_action(&asked.unwrap()), ("P.S.", Some("v2"), None));
        }
        // A rename of the target is passed along with the text.
        let mut req = scratch_req("P.S.");
        req.to = Some("v2".into());
        req.title = Some("Final".into());
        assert_eq!(
            scratch_action(&do_scratch(&entries, req).1.unwrap()),
            ("P.S.", Some("v2"), Some("Final"))
        );
        // No text is fine when there is a title to apply.
        let mut req = scratch_req("");
        req.to = Some("v2".into());
        req.title = Some("Final".into());
        assert!(do_scratch(&entries, req).1.is_some());
    }

    #[test]
    fn scratch_refuses_before_asking_the_page() {
        let never = |_: &CliCommand| -> Result<Map<String, Value>, String> { panic!("asked the page") };
        let mut named = pad("v2", true);
        named.name = Some("draft".into());
        let entries = vec![named, pad("v3", true), term("p1", 1)];
        let run = |tweak: &dyn Fn(&mut ScratchRequest)| {
            let mut req = scratch_req("hi");
            tweak(&mut req);
            scratch(&entries, 7, req, never)
        };
        let (code, json) = run(&|r| {
            r.to = Some("draft".into());
            r.new = true;
        });
        assert_eq!(code, 400);
        assert!(err(&json).contains("cannot be combined"), "{json}");
        assert_eq!(run(&|r| { r.to = Some("draft".into()); r.tab = true; }).0, 400);
        assert_eq!(run(&|r| { r.to = Some("draft".into()); r.collapsed = true; }).0, 400);
        assert_eq!(run(&|r| { r.tab = true; r.collapsed = true; }).0, 400);
        assert_eq!(run(&|r| r.title = Some("   ".into())).0, 400);
        assert_eq!(run(&|r| { r.text.clear(); r.to = Some("draft".into()); }).0, 400);
        // A pane that is not a pad, and one that matches nothing.
        assert_eq!(run(&|r| r.to = Some("p1".into())).0, 400);
        assert_eq!(run(&|r| r.to = Some("nothing like that".into())).0, 400);
    }

    #[test]
    fn scratch_misses_and_ties_never_repeat_the_argument_or_the_text() {
        let never = |_: &CliCommand| -> Result<Map<String, Value>, String> { panic!("asked the page") };
        let entries = vec![pad("v1", true), pad("v2", true)];
        let mut req = scratch_req(SECRET);
        req.to = Some(SECRET.into());
        let (code, json) = scratch(&entries, 7, req, never);
        assert_eq!(code, 400);
        assert!(!json.to_string().contains(SECRET), "{json}");
        // Two pads that match equally are listed for the caller to choose from.
        let mut req = scratch_req("hi");
        req.to = Some("scratch".into());
        let (code, json) = scratch(&entries, 7, req, never);
        assert_eq!(code, 400);
        assert!(err(&json).contains("v1") && err(&json).contains("v2"), "{json}");
    }

    #[test]
    fn scratch_passes_the_pages_failure_on() {
        let entries = vec![empty_pad("v2")];
        let (code, json) = scratch(&entries, 7, scratch_req("hi"), |_| {
            Err("The scratch pad could not take the text.".into())
        });
        assert_eq!(code, 400);
        assert!(err(&json).contains("could not take"), "{json}");
        let (code, json) = scratch(&entries, 7, scratch_req("hi"), |_| Err(pane_reply::NO_ANSWER.into()));
        assert_eq!(code, 504);
        assert_eq!(err(&json), pane_reply::NO_ANSWER);
    }

    fn browser_pane(id: &str, name: Option<&str>) -> PaneEntry {
        PaneEntry {
            id: id.into(),
            kind: "browser".into(),
            tab: "Main".into(),
            title: "localhost:5173".into(),
            name: name.map(str::to_string),
            in_active_tab: true,
            ..Default::default()
        }
    }

    fn shot_req(url: Option<&str>, pane: Option<&str>, tab: bool, cwd: &str) -> ShotRequest {
        ShotRequest {
            url: url.map(str::to_string),
            pane: pane.map(str::to_string),
            tab,
            cwd: cwd.into(),
        }
    }

    fn captured(id: &str) -> Result<Shot, String> {
        Ok(Shot {
            path: std::path::PathBuf::from(format!("C:/shots/shot-{id}-1.png")),
            loaded: id != "v12",
        })
    }

    /// Runs a `shot` request whose page answers `opened`, returning the answer, the command the
    /// page was asked to run, and the pane that was captured.
    fn do_shot(
        entries: &[PaneEntry],
        req: ShotRequest,
        opened: Result<Value, String>,
    ) -> ((u16, Value), Option<CliCommand>, Option<String>) {
        let mut asked = None;
        let mut took = None;
        let out = shot(
            entries,
            7,
            req,
            |cmd| {
                asked = Some(cmd.clone());
                opened.map(|v| v.as_object().unwrap().clone())
            },
            |id| {
                took = Some(id.to_string());
                captured(id)
            },
        );
        (out, asked, took)
    }

    #[test]
    fn shot_with_a_url_opens_a_new_pane_then_captures_it() {
        let dir = temp_repo("shot");
        let cwd = display(&dir);
        let entries = vec![browser_pane("v2", None)];
        let ((code, json), asked, took) =
            do_shot(&entries, shot_req(Some("5173"), None, true, &cwd), Ok(json!({ "id": "v12" })));
        assert_eq!(code, 200, "{json}");
        assert_eq!(took.as_deref(), Some("v12"));
        let cmd = asked.unwrap();
        assert_eq!((cmd.pty_id, cmd.tab, cmd.collapsed), (7, true, false));
        assert_eq!(cmd.action, CliAction::Browse { url: Some("http://localhost:5173/".into()) });
        assert_eq!(json["shot"]["id"], "v12");
        assert_eq!(json["shot"]["loaded"], false);
        assert!(json["shot"]["path"].as_str().unwrap().ends_with("shot-v12-1.png"), "{json}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shot_without_a_url_takes_the_named_or_newest_browser_pane() {
        let entries = vec![
            browser_pane("v9", Some("docs")),
            browser_pane("v10", None),
            term("p1", 1),
            pad("v11", true),
            browser_pane("v2", None),
        ];
        let never = |_: &CliCommand| -> Result<Map<String, Value>, String> { panic!("asked the page") };
        let take = |pane: Option<&str>| {
            let mut took = None;
            let (code, json) = shot(&entries, 7, shot_req(None, pane, false, "C:/"), never, |id| {
                took = Some(id.to_string());
                captured(id)
            });
            (code, json, took)
        };
        let (code, json, took) = take(None);
        assert_eq!(code, 200, "{json}");
        assert_eq!(took.as_deref(), Some("v10"));
        assert_eq!(json["shot"]["loaded"], true);
        assert_eq!(take(Some("docs")).2.as_deref(), Some("v9"));
        assert_eq!(take(Some("v2")).2.as_deref(), Some("v2"));
        let (code, json, took) = take(Some("p1"));
        assert_eq!(code, 400);
        assert!(err(&json).contains("not a browser"), "{json}");
        assert!(took.is_none());
    }

    #[test]
    fn shot_refuses_before_asking_the_page_or_capturing() {
        let never = |_: &CliCommand| -> Result<Map<String, Value>, String> { panic!("asked the page") };
        let no_capture = |_: &str| -> Result<Shot, String> { panic!("captured") };
        let entries = vec![browser_pane("v2", None)];
        let run = |req| shot(&entries, 7, req, never, no_capture);
        let (code, json) = run(shot_req(Some("5173"), Some("v2"), false, "C:/"));
        assert_eq!(code, 400);
        assert!(err(&json).contains("--pane"), "{json}");
        let (code, json) = run(shot_req(None, None, true, "C:/"));
        assert_eq!(code, 400);
        assert!(err(&json).contains("--tab"), "{json}");
        assert_eq!(run(shot_req(Some("example.com"), None, false, "C:/")).0, 400);
        let (code, json) = shot(&[], 7, shot_req(None, None, false, "C:/"), never, no_capture);
        assert_eq!(code, 400);
        assert!(err(&json).contains("No Local Browser pane is open"), "{json}");
        let (code, json) = run(shot_req(None, Some(SECRET), false, "C:/"));
        assert_eq!(code, 400);
        assert!(!json.to_string().contains(SECRET), "{json}");
    }

    #[test]
    fn shot_passes_the_pages_and_the_captures_failures_on() {
        let dir = temp_repo("shot-fail");
        let cwd = display(&dir);
        let req = || shot_req(Some("5173"), None, false, &cwd);
        let ((code, json), _, took) = do_shot(&[], req(), Err(pane_reply::NO_ANSWER.into()));
        assert_eq!(code, 504, "{json}");
        assert!(took.is_none());
        let ((code, json), _, took) = do_shot(&[], req(), Ok(json!({})));
        assert_eq!(code, 400);
        assert!(err(&json).contains("did not say"), "{json}");
        assert!(took.is_none());
        let (code, json) = shot(
            &[browser_pane("v2", None)],
            7,
            shot_req(None, None, false, &cwd),
            |_| panic!("asked the page"),
            |_| Err("the pane is not on screen; show it and try again".into()),
        );
        assert_eq!(code, 400);
        assert!(err(&json).contains("not on screen"), "{json}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
