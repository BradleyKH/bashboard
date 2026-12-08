//! The Database pane's Tauri commands (docs/design/database.md section 3.36). The state behind
//! them lives in `state.rs` and `metadata.rs` and takes no `AppHandle`, so its logic is tested
//! directly; the commands only resolve records, settings, the credential store, and dialogs.

mod agent_query;
mod auth;
mod metadata;
mod proposals;
mod state;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Listener, Manager};

use super::conn_string::Parsed;
use super::export::ExportFormat;
use super::history::{self, HistoryEntry, Recorder, Source};
use super::repo_scan;
use super::{CellValue, ConnectionRecord, RunEvent, RunOptions, SchemaNode, Secret, SessionInfo, Tag};
use crate::credential_store;
use crate::settings::{expand_env, SettingsState};

pub(crate) use agent_query::{agent_query, refusal, saved_records};
pub use proposals::{Outcome, ProposalView, Proposals};
pub use state::{DatabaseState, Emit};

/// How often idle metadata sessions and proposals are looked for.
const SWEEP_EVERY: Duration = Duration::from_secs(60);

const TARGET_PREFIX: &str = "bashboard:db/";
/// The credential's user name when the connection names no database user. Informational only.
const FALLBACK_USER: &str = "bashboard";
const SQLITE_EXTENSIONS: [&str; 4] = ["db", "sqlite", "sqlite3", "db3"];

/// The credential store target for a connection's saved password.
pub fn credential_target(connection_id: &str) -> Result<String, String> {
    let id = connection_id.trim();
    if id.is_empty() || id.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("The connection id is not valid.".into());
    }
    Ok(format!("{TARGET_PREFIX}{id}"))
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| e.to_string())?
}

fn record_for(app: &AppHandle, connection_id: &str) -> Result<ConnectionRecord, String> {
    let value = crate::workspace::connection_by_id(app, connection_id)?;
    serde_json::from_value(value).map_err(|e| format!("The saved connection is not valid: {e}"))
}

fn stored_password(connection_id: &str) -> Option<String> {
    credential_target(connection_id).ok().and_then(|t| credential_store::read(&t))
}

fn run_settings(app: &AppHandle) -> (usize, Option<Duration>) {
    let database = app.state::<SettingsState>().current().database;
    let timeout = (database.query_timeout_seconds > 0)
        .then(|| Duration::from_secs(database.query_timeout_seconds.into()));
    (database.max_rows as usize, timeout)
}

#[tauri::command]
pub async fn db_connect(
    app: AppHandle,
    pane_id: String,
    connection_id: String,
    password: Option<String>,
    database: Option<String>,
) -> Result<SessionInfo, String> {
    let password = password.map(Secret::new);
    blocking(move || {
        let record = record_for(&app, &connection_id)?;
        app.state::<DatabaseState>().connect(&pane_id, record, password, database, stored_password)
    })
    .await
}

#[tauri::command]
pub async fn db_disconnect(app: AppHandle, pane_id: String) -> Result<(), String> {
    blocking(move || {
        app.state::<DatabaseState>().disconnect(&pane_id);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn db_run(
    app: AppHandle,
    pane_id: String,
    sql: String,
    limit: usize,
    on_event: Channel<RunEvent>,
) -> Result<String, String> {
    blocking(move || {
        let (max_rows, timeout) = run_settings(&app);
        let state = app.state::<DatabaseState>();
        let mut emit: Emit = Arc::new(move |event| {
            let _ = on_event.send(event);
        });
        let recorder = match (state.history_target(&pane_id), crate::config_dir::config_dir(&app)) {
            (Some((connection_id, database)), Some(dir)) => {
                Recorder::new(history::persist_to(dir), &connection_id, Source::Pane, &sql, database)
            }
            _ => None,
        };
        if let Some(recorder) = &recorder {
            emit = recorder.wrap(emit);
        }
        let options = RunOptions { limit: limit.max(1), max_rows };
        state.run(&pane_id, sql, options, timeout, emit).inspect_err(|e| {
            if let Some(recorder) = &recorder {
                recorder.fail(e);
            }
        })
    })
    .await
}

/// The connection's query history, newest first (pane and `bb db query` runs).
#[tauri::command]
pub async fn db_history(app: AppHandle, connection_id: String) -> Result<Vec<HistoryEntry>, String> {
    blocking(move || {
        let dir = crate::config_dir::config_dir(&app).ok_or("no config directory")?;
        history::read(&dir, &connection_id)
    })
    .await
}

#[tauri::command]
pub async fn db_history_clear(app: AppHandle, connection_id: String) -> Result<(), String> {
    blocking(move || {
        let dir = crate::config_dir::config_dir(&app).ok_or("no config directory")?;
        history::clear(&dir, &connection_id)
    })
    .await
}

#[tauri::command]
pub fn db_cancel(state: tauri::State<'_, DatabaseState>, run_id: String) {
    state.cancel(&run_id);
}

#[tauri::command]
pub async fn db_fetch_more(app: AppHandle, run_id: String, result_index: usize, limit: usize) -> Result<(), String> {
    blocking(move || {
        let (_, timeout) = run_settings(&app);
        app.state::<DatabaseState>().fetch_more(&run_id, result_index, limit.max(1), timeout)
    })
    .await
}

#[tauri::command]
pub fn db_cell(
    state: tauri::State<'_, DatabaseState>,
    pane_id: String,
    result_index: usize,
    row: usize,
    col: usize,
) -> Result<CellValue, String> {
    state.cell(&pane_id, result_index, row, col)
}

/// Saves a connection's password. On Linux with no keyring and no permission to use the file
/// store, the error is `credential_store::NEEDS_FILE_PERMISSION` exactly, so the page can ask and
/// call again with `allow_file`.
#[tauri::command]
pub async fn db_set_password(
    app: AppHandle,
    connection_id: String,
    password: String,
    allow_file: Option<bool>,
) -> Result<(), String> {
    let password = Secret::new(password);
    blocking(move || {
        if password.0.is_empty() {
            return Err("The password is empty.".into());
        }
        if password.0.len() > credential_store::MAX_TOKEN_BYTES {
            return Err(format!("The password is over {} bytes.", credential_store::MAX_TOKEN_BYTES));
        }
        let target = credential_target(&connection_id)?;
        let allow_file = allow_file.unwrap_or(false)
            || app.state::<SettingsState>().current().linux.allow_file_credentials;
        let user = record_for(&app, &connection_id)
            .ok()
            .and_then(|r| r.user)
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| FALLBACK_USER.into());
        match credential_store::write_with(&target, &user, password.0.as_bytes(), allow_file) {
            Ok(_) => {
                // The store is now the password's source; a typed one would shadow it.
                app.state::<DatabaseState>().forget_password(&connection_id);
                Ok(())
            }
            Err(e) if e == credential_store::NEEDS_FILE_PERMISSION => Err(e),
            Err(e) => Err(format!("Could not store the password: {e}.")),
        }
    })
    .await
}

#[tauri::command]
pub async fn db_clear_password(app: AppHandle, connection_id: String) -> Result<(), String> {
    blocking(move || {
        app.state::<DatabaseState>().forget_password(&connection_id);
        let target = credential_target(&connection_id)?;
        credential_store::delete(&target)
            .map(|_| ())
            .map_err(|e| format!("Could not remove the saved password: {e}."))
    })
    .await
}

/// Writes a proposal's password to the credential store, mapping errors as `db_set_password`
/// does, so `NEEDS_FILE_PERMISSION` reaches the page exactly.
fn store_password(
    app: &AppHandle,
    connection_id: &str,
    user: &str,
    password: &Secret,
    allow_file: bool,
) -> Result<(), String> {
    let target = credential_target(connection_id)?;
    let allow_file = allow_file || app.state::<SettingsState>().current().linux.allow_file_credentials;
    match credential_store::write_with(&target, user, password.0.as_bytes(), allow_file) {
        Ok(_) => Ok(()),
        Err(e) if e == credential_store::NEEDS_FILE_PERMISSION => Err(e),
        Err(e) => Err(format!("Could not store the password: {e}.")),
    }
}

/// Settles a proposal from the connection dialog: saved as `connection_id` (with `name`, else the
/// draft's), or cancelled when `connection_id` is null. A save stores the proposal's password
/// before waking `bb`, so on `NEEDS_FILE_PERMISSION` the proposal stays open for a retry with
/// `allow_file`.
#[tauri::command]
pub async fn db_proposal_settle(
    app: AppHandle,
    proposal_id: String,
    connection_id: Option<String>,
    name: Option<String>,
    save_password: bool,
    allow_file: Option<bool>,
) -> Result<(), String> {
    blocking(move || {
        let proposals = app.state::<Proposals>();
        let state = app.state::<DatabaseState>();
        let saved = match connection_id {
            Some(id) => {
                credential_target(&id)?;
                let name = match name.filter(|n| !n.trim().is_empty()) {
                    Some(name) => name,
                    None => proposals.peek(&proposal_id)?.draft.name,
                };
                Some((id, name))
            }
            None => None,
        };
        let allow_file = allow_file.unwrap_or(false);
        proposals::settle_proposal(&proposals, &state, &proposal_id, saved, save_password, |id, user, password| {
            store_password(&app, id, user, password, allow_file)
        })
    })
    .await
}

/// Remembers a proposal's password for the session so the dialog's Test can connect before
/// Save: under `connection_id` when the dialog updates an existing connection, else under the
/// draft's id.
#[tauri::command]
pub fn db_proposal_attach(app: AppHandle, proposal_id: String, connection_id: Option<String>) -> Result<(), String> {
    proposals::attach_proposal(
        &app.state::<Proposals>(),
        &app.state::<DatabaseState>(),
        &proposal_id,
        connection_id.as_deref(),
    )
}

/// The open proposals, for a page that loaded after their `db://proposal` event.
#[tauri::command]
pub fn db_proposals_pending(app: AppHandle) -> Vec<ProposalView> {
    app.state::<Proposals>().pending()
}

/// The `db://proposal` payload.
#[derive(Serialize, Clone)]
struct ProposalEvent<'a> {
    proposals: &'a [ProposalView],
    bulk: bool,
}

/// Holds each parsed connection (with its source and optional tag) as a proposal and shows them
/// to the page in one `db://proposal` event, returning their views and a waiter for each. The
/// waiters exist before the event, so no settle can wake nobody.
pub(crate) fn register_proposals(
    app: &AppHandle,
    parsed: Vec<(Parsed, Option<String>, Option<Tag>)>,
    bulk: bool,
) -> Vec<(ProposalView, std::sync::mpsc::Receiver<Outcome>)> {
    let proposals = app.state::<Proposals>();
    let registered: Vec<_> = parsed
        .into_iter()
        .map(|(parsed, source, tag)| {
            let view = proposals.propose(parsed, source, tag);
            let waiter = proposals.wait(&view.proposal_id);
            (view, waiter)
        })
        .collect();
    let views: Vec<ProposalView> = registered.iter().map(|(view, _)| view.clone()).collect();
    let _ = app.emit("db://proposal", ProposalEvent { proposals: &views, bulk });
    registered
}

/// Scans `root` for connection strings (the Database pane's Import from repo, and its
/// unsaved-connections banner). With `register` each candidate is held as a proposal, its
/// password staying in the core, for the page to settle; without it nothing is held and each
/// view's `proposalId` is empty. Either way no `db://proposal` event is emitted, since the page
/// asked and has the answer.
#[tauri::command]
pub async fn db_import_scan(app: AppHandle, root: String, register: bool) -> Result<Vec<ProposalView>, String> {
    blocking(move || {
        let root = PathBuf::from(expand_env(&root));
        Ok(import_scan(&app.state::<Proposals>(), &root, None, register))
    })
    .await
}

/// Holds a connection string typed or pasted into the connection dialog as a proposal, so its
/// password reaches the dialog the same way a `bb db add` one does: held here, never sent back.
/// `engine` decides a keyword string both drivers could read. No `db://proposal` event, since
/// the page asked and has the answer.
#[tauri::command]
pub fn db_propose_string(app: AppHandle, input: String, engine: Option<super::Engine>) -> Result<ProposalView, String> {
    propose_string(&app.state::<Proposals>(), &input, engine)
}

/// The body of `db_propose_string`.
fn propose_string(proposals: &Proposals, input: &str, engine: Option<super::Engine>) -> Result<ProposalView, String> {
    let parsed = super::conn_string::parse(input, engine)?;
    Ok(proposals.propose(parsed, None, None))
}

/// The body of `db_import_scan`; `secrets_dir` overrides the .NET user secrets folder.
fn import_scan(proposals: &Proposals, root: &Path, secrets_dir: Option<&Path>, register: bool) -> Vec<ProposalView> {
    repo_scan::scan(root, secrets_dir)
        .into_iter()
        .map(|c| {
            if register {
                return proposals.propose(c.parsed, Some(c.source), Some(c.tag));
            }
            // The parsed password is dropped (and wiped) here, never held.
            ProposalView {
                proposal_id: String::new(),
                password_found: c.parsed.password.is_some(),
                draft: c.parsed.record,
                ignored: c.parsed.ignored,
                source: Some(c.source),
                engine_guessed: c.parsed.engine_guessed,
            }
        })
        .collect()
}

/// Opens the native picker for a SQLite file, or for any file (a CA bundle) when `any` is
/// true. `None` means the dialog was cancelled.
#[tauri::command]
pub async fn db_pick_file(
    app: AppHandle,
    current: Option<String>,
    any: Option<bool>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    // The blocking dialog call must stay off the main thread.
    blocking(move || {
        let mut dialog = app.dialog().file();
        if let Some(current) = current.filter(|c| !c.trim().is_empty()) {
            let current = PathBuf::from(expand_env(&current));
            if let Some(start) = current.parent().filter(|p| p.is_dir()) {
                dialog = dialog.set_directory(start);
            }
        }
        if !any.unwrap_or(false) {
            dialog = dialog.add_filter("SQLite databases", &SQLITE_EXTENSIONS);
        }
        let picked = dialog.add_filter("All files", &["*"]).blocking_pick_file();
        let Some(picked) = picked else { return Ok(None) };
        let path = picked.into_path().map_err(|e| e.to_string())?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
}

/// One level of the schema tree, on the metadata session for the connection and `database`
/// (None for the connection's own). Fails as `db_connect` does when a password is needed.
#[tauri::command]
pub async fn db_schema(
    app: AppHandle,
    connection_id: String,
    database: Option<String>,
    path: Vec<String>,
) -> Result<Vec<SchemaNode>, String> {
    blocking(move || {
        let record = record_for(&app, &connection_id)?;
        app.state::<DatabaseState>().schema(record, database, &path, stored_password, Instant::now())
    })
    .await
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    /// The export, when it goes to the clipboard.
    text: Option<String>,
    /// Where the file went; None for the clipboard or a cancelled save dialog.
    path: Option<String>,
    rows: usize,
}

/// Exports one result of a run, as text for the clipboard or, with `to_file`, to a file chosen
/// with the save dialog.
#[tauri::command]
pub async fn db_export(
    app: AppHandle,
    run_id: String,
    result_index: usize,
    format: ExportFormat,
    to_file: bool,
    table: Option<String>,
) -> Result<ExportResult, String> {
    // The blocking dialog call must stay off the main thread.
    blocking(move || {
        let state = app.state::<DatabaseState>();
        let (text, rows) = state.export(&run_id, result_index, format, table.as_deref())?;
        if !to_file {
            return Ok(ExportResult { text: Some(text), path: None, rows });
        }
        let Some(path) = save_path(&app, format)? else {
            return Ok(ExportResult { text: None, path: None, rows });
        };
        std::fs::write(&path, text).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        Ok(ExportResult { text: None, path: Some(path.to_string_lossy().into_owned()), rows })
    })
    .await
}

/// Asks for an export's file with the save dialog. Blocking, so it must stay off the main thread.
/// None when the dialog was cancelled.
fn save_path(app: &AppHandle, format: ExportFormat) -> Result<Option<PathBuf>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (label, ext) = match format {
        ExportFormat::Csv => ("CSV", "csv"),
        ExportFormat::Json => ("JSON", "json"),
        ExportFormat::Markdown => ("Markdown", "md"),
        ExportFormat::Insert => ("SQL", "sql"),
    };
    let picked = app
        .dialog()
        .file()
        .set_file_name(format!("result.{ext}"))
        .add_filter(label, &[ext])
        .add_filter("All files", &["*"])
        .blocking_save_file();
    let Some(picked) = picked else { return Ok(None) };
    picked.into_path().map(Some).map_err(|e| e.to_string())
}

/// A `db_export_all` progress report: the rows written so far.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportProgress {
    rows: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportAllResult {
    /// Where the file went; None for a cancelled save dialog or a cancelled export.
    path: Option<String>,
    /// Rows written, kept plus drained.
    rows: usize,
    cancelled: bool,
}

/// Saves a whole result past `database.maxRows` to a file chosen with the save dialog: the kept
/// rows, then the rest of its open cursor. Takes minutes on a big result, on a blocking thread;
/// `db_cancel(run_id)` stops it.
#[tauri::command]
pub async fn db_export_all(
    app: AppHandle,
    run_id: String,
    result_index: usize,
    format: ExportFormat,
    table: Option<String>,
    on_progress: Channel<ExportProgress>,
) -> Result<ExportAllResult, String> {
    blocking(move || {
        let Some(path) = save_path(&app, format)? else {
            return Ok(ExportAllResult { path: None, rows: 0, cancelled: false });
        };
        let (rows, cancelled) = app.state::<DatabaseState>().export_all(
            &run_id,
            result_index,
            format,
            table.as_deref(),
            &path,
            move |rows| {
                let _ = on_progress.send(ExportProgress { rows });
            },
        )?;
        let path = (!cancelled).then(|| path.to_string_lossy().into_owned());
        Ok(ExportAllResult { path, rows, cancelled })
    })
    .await
}

/// Moves a pane to another database: `USE` on SQL Server, a reconnect on Postgres.
#[tauri::command]
pub async fn db_use_database(app: AppHandle, pane_id: String, name: String) -> Result<(), String> {
    blocking(move || app.state::<DatabaseState>().use_database(&pane_id, &name)).await
}

/// Closes idle metadata sessions on a timer, and drops those whose saved connection changed or
/// went away as soon as `connections.json` is saved.
pub fn init(app: &AppHandle) {
    let handle = app.clone();
    app.listen("connections://changed", move |event| {
        // A file that is mid-edit or unreadable arrives as null; the next schema call compares
        // records anyway, so nothing is dropped on a guess.
        let Ok(Some(file)) = serde_json::from_str::<Option<Value>>(event.payload()) else { return };
        let records: Vec<ConnectionRecord> = file
            .get("connections")
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(|c| serde_json::from_value(c.clone()).ok()).collect())
            .unwrap_or_default();
        handle.state::<DatabaseState>().metadata.retain_records(&records);
        crate::workspace::prune_query_history(&handle, &file);
    });
    let handle = app.clone();
    let _ = thread::Builder::new().name("db-metadata-sweep".into()).spawn(move || loop {
        thread::sleep(SWEEP_EVERY);
        let state = handle.state::<DatabaseState>();
        state.metadata.sweep(Instant::now());
        proposals::sweep_proposals(&handle.state::<Proposals>(), &state, Instant::now());
    });
}
