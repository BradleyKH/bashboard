//! `POST /db` on the loopback receiver, for `bb db` (docs/design/database.md section 3.36). Like
//! `/worktree`, each request runs on its own thread (see `hooks::init`), since `add` and `import`
//! wait for the user to save or cancel in the connection dialog and `query` waits on a server.
//!
//! - `add` holds one connection, from a connection string or from fields plus a password, as a
//!   proposal and shows it in the dialog: 200 `{ saved: { id, name } }`, `{ cancelled: true }`,
//!   or `{ opened: true }` without `wait`.
//! - `import` scans a repo for connection strings: with `list` 200 `{ candidates }`, else the
//!   candidates go to the dialog's list and the answer is `add`'s, for the first one saved.
//! - `list` answers 200 `{ connections }`, those with agent access.
//! - `query` answers 200 `{ output, truncated, failed }`.
//! - `open` opens a Database pane on a saved connection beside the calling pane, through
//!   `cli://command`, and answers 200 `{ opened: { id, name, tag } }` at once. No data comes back.
//!
//! `query` and `open` name the connection by id, name, or keywords (`database::resolve`), with
//! the connection strings in the calling folder's repo settling a keyword that matches several.
//!
//! A bad request, or a refused query, is a 400 and an unreadable connections file a 500, each with
//! `{ error }`. The request may carry a password, so no error or answer repeats request text, and
//! no answer carries a password.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use serde::Deserialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter};

use crate::credential_store::wipe;
use crate::cli::{CliAction, CliCommand};
use crate::database::commands::{Outcome, agent_query, refusal, register_proposals, saved_records};
use crate::database::classify;
use crate::database::conn_string::{self, Parsed};
use crate::database::export::ExportFormat;
use crate::database::repo_scan::{self, Candidate};
use crate::database::resolve::{NoMatch, RepoEntry, resolve};
use crate::database::{ConnectionRecord, Engine, Secret, Tag};
use crate::files::{find_repo, normalize};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum DbRequest {
    Add(AddRequest),
    Import(ImportRequest),
    List(ListRequest),
    Query(QueryRequest),
    Open(OpenRequest),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AddRequest {
    cwd: String,
    #[serde(default)]
    connection_string: Option<String>,
    #[serde(default)]
    fields: Option<AddFields>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    engine: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    tag: Option<String>,
    #[serde(default)]
    save_password: bool,
    #[serde(default)]
    wait: bool,
}

/// Best effort, as `wipe` is: copies serde made while reading the body are out of reach.
impl Drop for AddRequest {
    fn drop(&mut self) {
        if let Some(s) = self.connection_string.take() {
            wipe(s);
        }
        if let Some(s) = self.password.take() {
            wipe(s);
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AddFields {
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    database: Option<String>,
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImportRequest {
    cwd: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    list: bool,
    #[serde(default)]
    wait: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListRequest {}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QueryRequest {
    connection: String,
    sql: String,
    format: String,
    #[serde(default)]
    limit: Option<u64>,
    /// The calling folder, whose repo settles a keyword; absent from an older `bb`.
    #[serde(default)]
    cwd: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OpenRequest {
    cwd: String,
    connection: String,
    #[serde(default)]
    sql: Option<String>,
    #[serde(default)]
    run: bool,
    #[serde(default)]
    collapsed: bool,
    #[serde(default)]
    tab: bool,
}

fn parse(body: &[u8]) -> Result<DbRequest, String> {
    serde_json::from_slice(body).map_err(|e| body_error(&e))
}

/// serde's own message can quote a value (`invalid type: string "..."`), which may be a
/// password, so only the field names this route defines are ever repeated.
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
    if text.starts_with("unknown variant") {
        return "invalid request body: op must be add, import, list, query, or open".into();
    }
    if e.is_syntax() || e.is_eof() {
        return "invalid request body: not JSON".into();
    }
    "invalid request body: a field has the wrong type".into()
}

fn error(code: u16, message: impl Into<String>) -> (u16, Value) {
    (code, json!({ "error": message.into() }))
}

/// Answers one `/db` request with a status and a JSON body. `pty_id` is the calling pane's pty,
/// which `open` splits beside.
pub fn handle(app: &AppHandle, pty_id: u32, body: &[u8]) -> (u16, Value) {
    let req = match parse(body) {
        Ok(r) => r,
        Err(msg) => return error(400, msg),
    };
    match req {
        DbRequest::Add(req) => add(app, req),
        DbRequest::Import(req) => import(app, req),
        DbRequest::List(_) => list(app),
        DbRequest::Query(req) => query(app, req),
        DbRequest::Open(req) => open(app, pty_id, req),
    }
}

// ---- add ---------------------------------------------------------------------------------------

/// A proposal from an `add` request, with its tag, and whether `bb` waits for the outcome.
fn build_add(mut req: AddRequest) -> Result<(Parsed, Option<Tag>, bool), String> {
    let engine = match req.engine.as_deref() {
        None => None,
        Some("postgres") => Some(Engine::Postgres),
        Some("sqlserver") => Some(Engine::Sqlserver),
        Some("mysql") => Some(Engine::Mysql),
        Some(_) => return Err("engine must be postgres, sqlserver, or mysql".into()),
    };
    let tag = match req.tag.as_deref() {
        None => None,
        Some("dev") => Some(Tag::Dev),
        Some("test") => Some(Tag::Test),
        Some("prod") => Some(Tag::Prod),
        Some(_) => return Err("tag must be dev, test, or prod".into()),
    };
    let password = req.password.take().map(Secret::new);
    let mut parsed = match (req.connection_string.take(), req.fields.take()) {
        (Some(_), Some(_)) => {
            return Err("send a connection string or fields, not both".into());
        }
        (None, None) => return Err("a connection string or fields are required".into()),
        (Some(input), None) => {
            if password.is_some() {
                return Err("a password goes inside the connection string, not beside it".into());
            }
            let parsed = conn_string::parse(&input, engine);
            wipe(input);
            parsed?
        }
        (None, Some(f)) => from_fields(&req.cwd, engine, f, password)?,
    };
    if let Some(name) = req.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        parsed.record.name = name.to_string();
    }
    parsed.record.save_password = req.save_password;
    Ok((parsed, tag, req.wait))
}

/// A path is SQLite, and a relative one is from `cwd`; otherwise the engine defaults to Postgres,
/// marked guessed so the dialog says so.
fn from_fields(
    cwd: &str,
    engine: Option<Engine>,
    f: AddFields,
    password: Option<Secret>,
) -> Result<Parsed, String> {
    let (engine, guessed, path) = match f.path.filter(|p| !p.trim().is_empty()) {
        Some(path) => {
            if engine.is_some() {
                return Err("a SQLite file path takes no engine".into());
            }
            if password.is_some() {
                return Err("a SQLite connection takes no password".into());
            }
            let joined = Path::new(cwd).join(path.trim());
            let abs = normalize(&joined.to_string_lossy())
                .map_err(|_| "the SQLite path is not valid from the working directory")?;
            (
                Engine::Sqlite,
                false,
                Some(abs.to_string_lossy().into_owned()),
            )
        }
        None => (engine.unwrap_or(Engine::Postgres), engine.is_none(), None),
    };
    let record = conn_string::from_fields(engine, f.host, f.port, f.database, f.user, path)?;
    Ok(Parsed {
        record,
        password,
        ignored: Vec::new(),
        engine_guessed: guessed,
    })
}

fn add(app: &AppHandle, req: AddRequest) -> (u16, Value) {
    let (parsed, tag, wait) = match build_add(req) {
        Ok(p) => p,
        Err(msg) => return error(400, msg),
    };
    let waiters: Vec<_> = register_proposals(app, vec![(parsed, None, tag)], false)
        .into_iter()
        .map(|(_, waiter)| waiter)
        .collect();
    if !wait {
        return (200, json!({ "opened": true }));
    }
    outcome_answer(first_saved(waiters))
}

// ---- import ------------------------------------------------------------------------------------

/// The folder to scan: `path` from `cwd` (default `cwd`), widened to its git repo's root. A
/// folder outside any repo is scanned as it is, as the pane's Import from repo scans a non-git
/// folder; the scan's own entry cap bounds a large one.
fn import_root(req: &ImportRequest) -> Result<PathBuf, String> {
    let cwd = normalize(&req.cwd).map_err(|_| "the working directory is not an absolute path")?;
    let dir = match req.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) => normalize(&cwd.join(p).to_string_lossy())
            .map_err(|_| "the import path is not valid from the working directory")?,
        None => cwd,
    };
    if !dir.is_dir() {
        return Err("the folder to import from does not exist".into());
    }
    let repo = find_repo(&dir.to_string_lossy())?;
    Ok(PathBuf::from(repo.root))
}

fn candidate_json(c: &Candidate) -> Value {
    let r = &c.parsed.record;
    let mut v = json!({
        "name": r.name,
        "engine": r.engine,
        "source": c.source,
        "tag": c.tag,
        "passwordFound": c.parsed.password.is_some(),
    });
    if let Some(host) = &r.host {
        v["host"] = json!(host);
    }
    if let Some(database) = &r.database {
        v["database"] = json!(database);
    }
    v
}

fn import(app: &AppHandle, req: ImportRequest) -> (u16, Value) {
    let root = match import_root(&req) {
        Ok(r) => r,
        Err(msg) => return error(400, msg),
    };
    let found = repo_scan::scan(&root, None);
    // Nothing found opens nothing: an empty list is no use to the user.
    if req.list || found.is_empty() {
        let candidates: Vec<Value> = found.iter().map(candidate_json).collect();
        return (200, json!({ "candidates": candidates }));
    }
    let parsed = found
        .into_iter()
        .map(|c| (c.parsed, Some(c.source), Some(c.tag)))
        .collect();
    let waiters: Vec<_> = register_proposals(app, parsed, true)
        .into_iter()
        .map(|(_, waiter)| waiter)
        .collect();
    if !req.wait {
        return (200, json!({ "opened": true }));
    }
    outcome_answer(first_saved(waiters))
}

// ---- waiting -----------------------------------------------------------------------------------

/// The first proposal saved, as `(id, name)`, or None once every one is cancelled. A waiter whose
/// proposal is gone without an outcome counts as cancelled. Each waiter is read on a thread of its
/// own so a save answers at once, not after every earlier proposal settles; the threads end as
/// their proposals settle or are swept.
fn first_saved(waiters: Vec<Receiver<Outcome>>) -> Option<(String, String)> {
    if let [_] = waiters.as_slice() {
        return match waiters.into_iter().next()?.recv() {
            Ok(Outcome::Saved { id, name }) => Some((id, name)),
            _ => None,
        };
    }
    let (tx, rx) = mpsc::channel();
    for waiter in waiters {
        let tx = tx.clone();
        let _ = thread::Builder::new()
            .name("db-route-wait".into())
            .spawn(move || {
                let _ = tx.send(waiter.recv().ok());
            });
    }
    drop(tx);
    rx.into_iter().find_map(|outcome| match outcome {
        Some(Outcome::Saved { id, name }) => Some((id, name)),
        _ => None,
    })
}

fn outcome_answer(saved: Option<(String, String)>) -> (u16, Value) {
    match saved {
        Some((id, name)) => (200, json!({ "saved": { "id": id, "name": name } })),
        None => (200, json!({ "cancelled": true })),
    }
}

// ---- list and query ----------------------------------------------------------------------------

/// The saved connections with agent access, as `bb db list` shows them.
fn agent_connections(file: Option<&Value>) -> Vec<Value> {
    file.and_then(|f| f.get("connections"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| serde_json::from_value::<ConnectionRecord>(c.clone()).ok())
        .filter(|r| r.agent_access)
        .map(|r| json!({ "id": r.id, "name": r.name, "engine": r.engine, "tag": r.tag }))
        .collect()
}

fn list(app: &AppHandle) -> (u16, Value) {
    match crate::workspace::connections_load(app.clone()) {
        Ok(file) => (
            200,
            json!({ "connections": agent_connections(file.as_ref()) }),
        ),
        Err(msg) => error(500, msg),
    }
}

fn export_format(format: &str) -> Result<ExportFormat, String> {
    match format {
        "json" => Ok(ExportFormat::Json),
        "csv" => Ok(ExportFormat::Csv),
        "md" => Ok(ExportFormat::Markdown),
        _ => Err("format must be json, csv, or md".into()),
    }
}

fn query(app: &AppHandle, req: QueryRequest) -> (u16, Value) {
    let format = match export_format(&req.format) {
        Ok(f) => f,
        Err(msg) => return error(400, msg),
    };
    let limit = req.limit.map(|l| usize::try_from(l).unwrap_or(usize::MAX));
    let cwd = req.cwd.as_deref();
    match agent_query(app, &req.connection, &req.sql, format, limit, || repo_entries(cwd)) {
        Ok(out) => (
            200,
            json!({ "output": out.output, "truncated": out.truncated, "failed": out.failed }),
        ),
        Err(msg) => error(400, msg),
    }
}

// ---- open --------------------------------------------------------------------------------------

/// The connection strings in `cwd`'s repo, for settling a keyword; none outside a repo.
fn repo_entries(cwd: Option<&str>) -> Vec<RepoEntry> {
    let Some(cwd) = cwd else { return Vec::new() };
    let Ok(dir) = normalize(cwd) else { return Vec::new() };
    let Ok(repo) = find_repo(&dir.to_string_lossy()) else { return Vec::new() };
    repo_scan::scan(Path::new(&repo.root), None).iter().map(RepoEntry::from_candidate).collect()
}

/// The pane a `bb db open` asks for, checked: the connection it names and the command that opens
/// it. `--run` takes only SQL that reads, as `bb db query` does, so an agent cannot write through
/// the user's pane; SQL left in the editor is the user's to run or not.
fn build_open(
    records: &[ConnectionRecord],
    repo: impl FnOnce() -> Vec<RepoEntry>,
    pty_id: u32,
    req: OpenRequest,
) -> Result<(ConnectionRecord, CliCommand), String> {
    let record = resolve(
        records,
        &req.connection,
        repo,
        |_| true,
        NoMatch { hint: "The user saves connections in a Database pane, or `bb db import` offers a repo's." },
    )?;
    if req.collapsed && req.tab {
        return Err("--collapsed and --tab cannot be combined".into());
    }
    let sql = req.sql.filter(|s| !s.trim().is_empty());
    if req.run {
        let Some(sql) = &sql else {
            return Err("--run needs SQL to run".into());
        };
        // `refusal` lets any SQLite script through, since `bb db query` opens SQLite read-only;
        // the user's pane does not, so the classifier guards every engine here.
        let why = if classify::has_write(sql, record.engine) {
            Some("Agents can only read: this script has a statement that writes.".to_string())
        } else {
            refusal(sql, record.engine)
        };
        if let Some(why) = why {
            return Err(format!("{why} Leave off --run to put it in the editor for the user to run."));
        }
    }
    let cmd = CliCommand {
        pty_id,
        collapsed: req.collapsed,
        tab: req.tab,
        action: CliAction::Database { connection_id: record.id.clone(), sql, run: req.run },
    };
    Ok((record, cmd))
}

fn open(app: &AppHandle, pty_id: u32, req: OpenRequest) -> (u16, Value) {
    let file = match crate::workspace::connections_load(app.clone()) {
        Ok(f) => f,
        Err(msg) => return error(500, msg),
    };
    let cwd = req.cwd.clone();
    match build_open(&saved_records(file.as_ref()), || repo_entries(Some(&cwd)), pty_id, req) {
        Ok((record, cmd)) => {
            let _ = app.emit("cli://command", cmd);
            (200, json!({ "opened": { "id": record.id, "name": record.name, "tag": record.tag } }))
        }
        Err(msg) => error(400, msg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Auth;
    use std::sync::mpsc::Sender;
    use std::time::Duration;

    const PW: &str = "hunter2-secret";

    fn cwd() -> String {
        std::env::temp_dir().to_string_lossy().into_owned()
    }

    fn parse_err(body: &str) -> String {
        match parse(body.as_bytes()) {
            Ok(_) => panic!("parsed: {body}"),
            Err(e) => e,
        }
    }

    fn add_req(body: Value) -> AddRequest {
        let mut v = json!({ "op": "add", "cwd": cwd() });
        for (k, val) in body.as_object().unwrap() {
            v[k] = val.clone();
        }
        match parse(v.to_string().as_bytes()) {
            Ok(DbRequest::Add(a)) => a,
            Ok(_) => panic!("not an add"),
            Err(e) => panic!("{e}"),
        }
    }

    fn built(body: Value) -> (Parsed, Option<Tag>, bool) {
        match build_add(add_req(body)) {
            Ok(b) => b,
            Err(e) => panic!("{e}"),
        }
    }

    fn add_err(body: Value) -> String {
        match build_add(add_req(body)) {
            Ok(_) => panic!("built"),
            Err(e) => e,
        }
    }

    #[test]
    fn db_route_parses_each_op() {
        let body = r#"{"op":"import","cwd":"C:/r","path":null,"list":true,"wait":false}"#;
        assert!(matches!(
            parse(body.as_bytes()),
            Ok(DbRequest::Import(ImportRequest { list: true, .. }))
        ));
        assert!(matches!(parse(br#"{"op":"list"}"#), Ok(DbRequest::List(_))));
        let q = br#"{"op":"query","connection":"c","sql":"select 1","format":"md","limit":null}"#;
        match parse(q) {
            Ok(DbRequest::Query(q)) => {
                assert_eq!(
                    (q.connection.as_str(), q.sql.as_str(), q.limit),
                    ("c", "select 1", None)
                );
            }
            _ => panic!("not a query"),
        }
        // The exact body `bb db add` sends.
        let (parsed, tag, wait) = built(json!({
            "name": null, "tag": "dev", "engine": null, "savePassword": false, "wait": true,
            "connectionString": format!("Host=localhost;Database=app;Username=me;Password={PW}"),
        }));
        assert_eq!((tag, wait), (Some(Tag::Dev), true));
        assert_eq!(parsed.record.engine, Engine::Postgres);
        assert_eq!(
            parsed.password.as_ref().map(Secret::expose).as_deref(),
            Some(PW)
        );
    }

    #[test]
    fn db_route_rejects_bad_bodies_without_echoing_them() {
        for (body, want) in [
            ("not json".to_string(), "not JSON"),
            (r#"{"op":"drop"}"#.to_string(), "op must be"),
            (r#"{"cwd":"x"}"#.to_string(), "invalid request body"),
            (r#"{"op":"list","extra":1}"#.to_string(), "unknown field"),
            (
                format!(r#"{{"op":"add","cwd":"x","{PW}":1}}"#),
                "unknown field",
            ),
            (
                format!(r#"{{"op":"add","cwd":"x","password":["{PW}"]}}"#),
                "wrong type",
            ),
            (
                format!(r#"{{"op":"add","cwd":"x","connectionString":{{"{PW}":1}}}}"#),
                "wrong type",
            ),
            (
                format!(r#"{{"op":"add","cwd":"x","fields":{{"port":"{PW}"}}}}"#),
                "wrong type",
            ),
            (
                r#"{"op":"query","connection":"c","sql":"s"}"#.to_string(),
                "missing field format",
            ),
        ] {
            let e = parse_err(&body);
            assert!(e.contains(want), "{body}: {e}");
            assert!(!e.contains(PW), "{body}: {e}");
        }
    }

    #[test]
    fn db_route_add_applies_name_tag_and_save_password() {
        let (parsed, tag, wait) = built(json!({
            "connectionString": "Data Source=db.example.com;Initial Catalog=Shop;User Id=app",
            "name": " Orders ", "tag": "prod", "savePassword": true,
        }));
        assert_eq!(parsed.record.name, "Orders");
        assert_eq!(parsed.record.engine, Engine::Sqlserver);
        assert!(parsed.record.save_password);
        assert_eq!((tag, wait), (Some(Tag::Prod), false));
        assert!(parsed.password.is_none());
        // The engine hint settles a string either driver could read.
        let (parsed, ..) = built(json!({
            "connectionString": "Server=h;Database=d;User Id=u", "engine": "postgres",
        }));
        assert_eq!(parsed.record.engine, Engine::Postgres);
        // MySQL's keywords are shared with both, so only the hint can name it.
        let (parsed, ..) = built(json!({
            "connectionString": "Server=h;Database=d;Uid=u", "engine": "mysql",
        }));
        assert_eq!(parsed.record.engine, Engine::Mysql);
    }

    #[test]
    fn db_route_add_from_fields() {
        let (parsed, ..) = built(json!({
            "fields": { "host": "localhost", "port": 5433, "database": "app", "user": "me" },
            "password": PW,
        }));
        assert_eq!(parsed.record.engine, Engine::Postgres);
        assert!(parsed.engine_guessed);
        assert_eq!(parsed.record.port, Some(5433));
        assert_eq!(
            parsed.password.as_ref().map(Secret::expose).as_deref(),
            Some(PW)
        );
        let (parsed, ..) = built(json!({
            "fields": { "host": "h", "database": null }, "engine": "sqlserver",
        }));
        assert_eq!(parsed.record.engine, Engine::Sqlserver);
        assert!(!parsed.engine_guessed && parsed.password.is_none());
        // The record leaves port and user empty; the engine's connect applies 3306 and root.
        let (parsed, ..) = built(json!({
            "fields": { "host": "h", "database": "shop" }, "engine": "mysql",
        }));
        assert_eq!(parsed.record.engine, Engine::Mysql);
        assert!(!parsed.engine_guessed);
        assert_eq!(parsed.record.auth, Some(Auth::Password));
        assert_eq!((parsed.record.port, parsed.record.user.as_deref()), (None, None));
        // A relative SQLite path is from the working directory.
        let (parsed, ..) = built(json!({ "fields": { "path": "data/app.db" } }));
        assert_eq!(parsed.record.engine, Engine::Sqlite);
        let want = Path::new(&cwd()).join("data").join("app.db");
        assert_eq!(parsed.record.path.as_deref().map(PathBuf::from), Some(want));
        assert_eq!(parsed.record.name, "app.db");
    }

    #[test]
    fn db_route_add_refusals_never_echo_the_secret() {
        let cs = format!("Host=h;Password={PW}");
        for (body, want) in [
            (json!({}), "are required"),
            (
                json!({ "connectionString": cs, "fields": { "host": "h" } }),
                "not both",
            ),
            (
                json!({ "connectionString": cs, "password": PW }),
                "inside the connection string",
            ),
            (
                json!({ "connectionString": format!("Host=;Password={PW}") }),
                "names no server",
            ),
            (json!({ "connectionString": format!("Password={PW}") }), ""),
            (
                json!({ "fields": { "path": "a.db" }, "password": PW }),
                "takes no password",
            ),
            (
                json!({ "fields": { "path": "a.db" }, "engine": "postgres" }),
                "takes no engine",
            ),
            (
                json!({ "fields": { "port": 1 }, "password": PW }),
                "needs a host",
            ),
            (
                json!({ "connectionString": cs, "engine": "oracle" }),
                "engine must be postgres, sqlserver, or mysql",
            ),
            (
                json!({ "connectionString": cs, "tag": "staging" }),
                "tag must be",
            ),
        ] {
            let e = add_err(body.clone());
            assert!(e.contains(want), "{body}: {e}");
            assert!(!e.contains(PW), "{body}: {e}");
        }
    }

    #[test]
    fn db_route_import_root_is_the_repo_root() {
        let base = std::env::temp_dir().join(format!("bashboard-db-route-{}", std::process::id()));
        let nested = base.join("src").join("api");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(base.join(".git")).unwrap();
        let req = |cwd: &Path, path: Option<&str>| ImportRequest {
            cwd: cwd.to_string_lossy().into_owned(),
            path: path.map(String::from),
            list: true,
            wait: false,
        };
        let root = |r: Result<PathBuf, String>| normalize(&r.unwrap().to_string_lossy()).unwrap();
        let want = normalize(&base.to_string_lossy()).unwrap();
        assert_eq!(root(import_root(&req(&nested, None))), want);
        assert_eq!(root(import_root(&req(&base, Some("src/api")))), want);
        assert_eq!(root(import_root(&req(&nested, Some("..")))), want);
        let e = import_root(&req(&base, Some("missing"))).unwrap_err();
        assert!(e.contains("does not exist"), "{e}");
        assert!(import_root(&req(Path::new("relative"), None)).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn db_route_candidates_carry_no_password() {
        let parsed =
            conn_string::parse(&format!("postgres://me:{PW}@localhost/app"), None).unwrap();
        let c = Candidate {
            parsed,
            source: "appsettings.json".into(),
            key: "Default".into(),
            project: "Api".into(),
            tag: Tag::Dev,
        };
        let v = candidate_json(&c);
        assert_eq!(v["engine"], "postgres");
        assert_eq!(v["host"], "localhost");
        assert_eq!(v["database"], "app");
        assert_eq!(v["tag"], "dev");
        assert_eq!(v["passwordFound"], true);
        assert!(!v.to_string().contains(PW));
    }

    #[test]
    fn db_route_waits_for_the_first_save() {
        let pair = || mpsc::channel::<Outcome>();
        let saved = |tx: &Sender<Outcome>| {
            tx.send(Outcome::Saved {
                id: "c1".into(),
                name: "app".into(),
            })
            .unwrap();
        };
        // One proposal: saved, cancelled, or gone.
        let (tx, rx) = pair();
        saved(&tx);
        assert_eq!(first_saved(vec![rx]), Some(("c1".into(), "app".into())));
        let (tx, rx) = pair();
        tx.send(Outcome::Cancelled).unwrap();
        assert_eq!(first_saved(vec![rx]), None);
        let (tx, rx) = pair();
        drop(tx);
        assert_eq!(first_saved(vec![rx]), None);
        // Several: a later save answers while an earlier proposal is still open.
        let (open_tx, open_rx) = pair();
        let (tx, rx) = pair();
        let (cancel_tx, cancel_rx) = pair();
        cancel_tx.send(Outcome::Cancelled).unwrap();
        let waiting = thread::spawn(move || first_saved(vec![open_rx, cancel_rx, rx]));
        thread::sleep(Duration::from_millis(50));
        saved(&tx);
        assert_eq!(waiting.join().unwrap(), Some(("c1".into(), "app".into())));
        drop(open_tx);
        // Every one cancelled or gone.
        let (a, ra) = pair();
        let (b, rb) = pair();
        a.send(Outcome::Cancelled).unwrap();
        drop(b);
        assert_eq!(first_saved(vec![ra, rb]), None);
        assert_eq!(outcome_answer(None), (200, json!({ "cancelled": true })));
        assert_eq!(
            outcome_answer(Some(("c1".into(), "app".into()))),
            (200, json!({ "saved": { "id": "c1", "name": "app" } }))
        );
    }

    #[test]
    fn db_route_lists_only_agent_connections() {
        let file = json!({ "connections": [
            { "id": "a", "name": "A", "engine": "sqlite", "path": "a.db", "agentAccess": true, "tag": "dev" },
            { "id": "b", "name": "B", "engine": "sqlite", "path": "b.db" },
            { "id": "bad", "agentAccess": true },
        ] });
        assert_eq!(
            agent_connections(Some(&file)),
            vec![json!({ "id": "a", "name": "A", "engine": "sqlite", "tag": "dev" })]
        );
        assert!(agent_connections(None).is_empty());
    }

    #[test]
    fn db_route_maps_formats() {
        assert_eq!(export_format("md"), Ok(ExportFormat::Markdown));
        assert_eq!(export_format("csv"), Ok(ExportFormat::Csv));
        assert_eq!(export_format("json"), Ok(ExportFormat::Json));
        assert!(export_format("markdown").is_err());
        assert!(export_format("insert").is_err());
    }

    fn open_req(body: Value) -> OpenRequest {
        let mut v = json!({ "op": "open", "cwd": cwd() });
        for (k, val) in body.as_object().unwrap() {
            v[k] = val.clone();
        }
        match parse(v.to_string().as_bytes()) {
            Ok(DbRequest::Open(o)) => o,
            Ok(_) => panic!("not an open"),
            Err(e) => panic!("{e}"),
        }
    }

    fn open_records() -> Vec<ConnectionRecord> {
        serde_json::from_value(json!([
            { "id": "pg", "name": "Shop QA", "engine": "postgres", "host": "qa", "database": "shop", "tag": "test" },
            { "id": "lite", "name": "Local", "engine": "sqlite", "path": "app.db", "tag": "dev" },
        ]))
        .unwrap()
    }

    #[test]
    fn db_route_open_builds_the_pane_command() {
        let (record, cmd) = build_open(
            &open_records(),
            Vec::new,
            7,
            open_req(json!({ "connection": "test", "sql": "select * from widgets", "run": true, "tab": true })),
        )
        .unwrap();
        assert_eq!(record.id, "pg");
        assert_eq!(
            serde_json::to_value(&cmd).unwrap(),
            json!({ "ptyId": 7, "collapsed": false, "tab": true, "action": {
                "kind": "database", "connectionId": "pg", "sql": "select * from widgets", "run": true,
            } })
        );
        // No SQL opens the pane on the connection alone.
        let (_, cmd) = build_open(&open_records(), Vec::new, 7, open_req(json!({ "connection": "Local" }))).unwrap();
        assert_eq!(
            serde_json::to_value(&cmd.action).unwrap(),
            json!({ "kind": "database", "connectionId": "lite", "run": false })
        );
    }

    #[test]
    fn db_route_open_runs_only_reads() {
        let e = build_open(
            &open_records(),
            Vec::new,
            1,
            open_req(json!({ "connection": "pg", "sql": "delete from widgets", "run": true })),
        )
        .unwrap_err();
        assert!(e.contains("Agents can only read") && e.contains("Leave off --run"), "{e}");
        // SQLite too: the pane, unlike `bb db query`'s session, does not open it read-only.
        let e = build_open(
            &open_records(),
            Vec::new,
            1,
            open_req(json!({ "connection": "lite", "sql": "delete from widgets", "run": true })),
        )
        .unwrap_err();
        assert!(e.contains("Agents can only read"), "{e}");
        assert!(build_open(&open_records(), Vec::new, 1, open_req(json!({ "connection": "lite", "sql": "select 1", "run": true }))).is_ok());
        // Without --run a write may sit in the editor for the user.
        assert!(build_open(&open_records(), Vec::new, 1, open_req(json!({ "connection": "pg", "sql": "delete from widgets" }))).is_ok());
        let e = build_open(&open_records(), Vec::new, 1, open_req(json!({ "connection": "pg", "run": true }))).unwrap_err();
        assert!(e.contains("--run needs SQL"), "{e}");
        let e = build_open(&open_records(), Vec::new, 1, open_req(json!({ "connection": "pg", "tab": true, "collapsed": true }))).unwrap_err();
        assert!(e.contains("cannot be combined"), "{e}");
        let e = build_open(&open_records(), Vec::new, 1, open_req(json!({ "connection": "postgres://u:hunter2@h/d" }))).unwrap_err();
        assert!(e.contains("No saved connection") && !e.contains("hunter2"), "{e}");
    }

    #[test]
    fn db_route_errors_are_json() {
        assert_eq!(error(400, "nope"), (400, json!({ "error": "nope" })));
    }
}
