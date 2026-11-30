//! The Database pane's Tauri commands (docs/design/database.md section 3.36). The state behind
//! them lives in `state.rs` and `metadata.rs` and takes no `AppHandle`, so its logic is tested
//! directly; the commands only resolve records, settings, the credential store, and dialogs.

mod auth;
mod metadata;
mod state;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use tauri::ipc::Channel;
use tauri::{AppHandle, Listener, Manager};

use super::export::ExportFormat;
use super::{CellValue, ConnectionRecord, RunEvent, RunOptions, SchemaNode, Secret, SessionInfo};
use crate::credential_store;
use crate::settings::{expand_env, SettingsState};

pub use state::{DatabaseState, Emit};

/// How often idle metadata sessions are looked for.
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
        let emit: Emit = Arc::new(move |event| {
            let _ = on_event.send(event);
        });
        let options = RunOptions { limit: limit.max(1), max_rows };
        app.state::<DatabaseState>().run(&pane_id, sql, options, timeout, emit)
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
    use tauri_plugin_dialog::DialogExt;
    // The blocking dialog call must stay off the main thread.
    blocking(move || {
        let state = app.state::<DatabaseState>();
        let (text, rows) = state.export(&run_id, result_index, format, table.as_deref())?;
        if !to_file {
            return Ok(ExportResult { text: Some(text), path: None, rows });
        }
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
        let Some(picked) = picked else { return Ok(ExportResult { text: None, path: None, rows }) };
        let path = picked.into_path().map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        Ok(ExportResult { text: None, path: Some(path.to_string_lossy().into_owned()), rows })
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
    });
    let handle = app.clone();
    let _ = thread::Builder::new().name("db-metadata-sweep".into()).spawn(move || loop {
        thread::sleep(SWEEP_EVERY);
        handle.state::<DatabaseState>().metadata.sweep(Instant::now());
    });
}
