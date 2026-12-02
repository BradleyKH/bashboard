//! `bb db query` on the core's side (docs/design/database.md section 3.36, "Agent queries"): one
//! script on a connection the user marked `agentAccess`, on a session of its own that is opened
//! read-only and closed at the end. It goes through `DatabaseState`'s connect, run, and export,
//! so credential resolution, error scrubbing, and the query timeout are the pane's own. The agent
//! never sees a password: one the core does not already hold is an error, not a prompt.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tauri::{AppHandle, Manager};

use super::super::classify;
use super::super::export::ExportFormat;
use super::super::history::{self, Persist, Recorder, Source};
use super::super::{ConnectionRecord, Engine, RunEvent, RunOptions};
use super::auth::{AUTH_FAILED_PREFIX, NEEDS_PASSWORD};
use super::state::{DatabaseState, Emit};
use crate::lock::LockExt;
use crate::settings::SettingsState;

/// Statements that would let a Postgres script leave the read-only transaction the session
/// starts in (`SET default_transaction_read_only = off`, `BEGIN READ WRITE`) or end it.
const PG_SESSION_KEYWORDS: &[&str] = &[
    "SET", "RESET", "BEGIN", "START", "COMMIT", "ROLLBACK", "END", "DO", "CALL",
];

/// The MySQL counterpart: `SET SESSION TRANSACTION READ WRITE` and `START TRANSACTION READ WRITE`
/// lift the session's read-only mode, the rest end its transaction or run text the classifier
/// cannot read (`PREPARE`, `EXECUTE`, `CALL`).
const MYSQL_SESSION_KEYWORDS: &[&str] = &[
    "SET", "START", "BEGIN", "COMMIT", "ROLLBACK", "CALL", "PREPARE", "EXECUTE",
];

static NEXT_PANE: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq)]
pub struct AgentOutput {
    pub output: String,
    /// Some result set stopped at the limit with rows left.
    pub truncated: bool,
    /// The engine reported an error, whose text is in `output`, so `bb` can exit nonzero.
    pub failed: bool,
}

/// Runs `sql` on the saved connection named or identified by `connection`, for `bb db query`.
/// `limit` defaults to, and is capped at, `database.rowLimit`.
pub(crate) fn agent_query(
    app: &AppHandle,
    connection: &str,
    sql: &str,
    format: ExportFormat,
    limit: Option<usize>,
) -> Result<AgentOutput, String> {
    let file = crate::workspace::connections_load(app.clone())?;
    let record = find_connection(file.as_ref(), connection)?;
    let database = app.state::<SettingsState>().current().database;
    let timeout = (database.query_timeout_seconds > 0)
        .then(|| Duration::from_secs(database.query_timeout_seconds.into()));
    let persist = crate::config_dir::config_dir(app).map(history::persist_to);
    run_agent_query(
        &app.state::<DatabaseState>(),
        record,
        sql,
        format,
        limit,
        database.row_limit as usize,
        timeout,
        super::stored_password,
        persist,
    )
}

/// The saved connection whose id is `connection`, else the one whose name is exactly
/// `connection`. Entries that do not parse are skipped, as the pane skips them. No error repeats
/// `connection`: an agent may pass a connection string, password and all, where a name belongs.
pub(super) fn find_connection(
    file: Option<&Value>,
    connection: &str,
) -> Result<ConnectionRecord, String> {
    let records: Vec<ConnectionRecord> = file
        .and_then(|f| f.get("connections"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|c| serde_json::from_value(c.clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    if let Some(record) = records.iter().find(|r| r.id == connection) {
        return Ok(record.clone());
    }
    let named: Vec<&ConnectionRecord> = records.iter().filter(|r| r.name == connection).collect();
    match named.as_slice() {
        [] => Err(
            "No saved connection has that name or id. `bb db list` shows the ones agents can use."
                .into(),
        ),
        [one] => Ok((*one).clone()),
        many => {
            let ids: Vec<&str> = many.iter().map(|r| r.id.as_str()).collect();
            Err(format!(
                "{} saved connections have that name; use one of their ids: {}.",
                many.len(),
                ids.join(", ")
            ))
        }
    }
}

/// Why a script may not run for an agent before any connection is made, if it may not. Only
/// SQLite's read-only open is enforced by the engine; a Postgres or MySQL script can switch its
/// session's read-only mode off, and SQL Server has no read-only mode at all, so all three rely
/// on the classifier.
pub(super) fn refusal(sql: &str, engine: Engine) -> Option<String> {
    if engine == Engine::Sqlite {
        return None;
    }
    if classify::has_write(sql, engine) {
        return Some("Agents can only read: this script has a statement that writes.".into());
    }
    let session_keywords = match engine {
        Engine::Postgres => PG_SESSION_KEYWORDS,
        Engine::Mysql => MYSQL_SESSION_KEYWORDS,
        _ => &[],
    };
    if !session_keywords.is_empty() {
        let statements = classify::classify(sql, engine);
        if let Some(s) = statements
            .iter()
            .find(|s| session_keywords.contains(&s.keyword.as_str()))
        {
            return Some(format!(
                "Agents can only read: {} statements are not allowed, since they can change the \
                 session's read-only mode.",
                s.keyword
            ));
        }
    }
    if engine == Engine::Postgres {
        let lower = sql.to_ascii_lowercase();
        if lower.contains("set_config") {
            return Some(
                "Agents can only read: set_config is not allowed, since it can change the \
                         session's read-only mode."
                    .into(),
            );
        }
        // A Unicode-escaped name or string (`U&"\0073et_config"`) can spell set_config, or any
        // other name, past the text match above, so none is allowed. Postgres allows no space
        // between U& and the quote, so the plain match catches every one.
        if lower.contains("u&\"") || lower.contains("u&'") {
            return Some(
                "Agents can only read: Unicode-escaped names and strings (U&\"...\" or U&'...') \
                 are not allowed, since they can hide a function name. Write names and strings \
                 out plainly."
                    .into(),
            );
        }
    }
    None
}

/// The body of `agent_query`, apart from the app: `row_limit` and `timeout` are the settings',
/// `stored` reads the credential store, and `persist` records the run in the query history.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_agent_query(
    state: &DatabaseState,
    record: ConnectionRecord,
    sql: &str,
    format: ExportFormat,
    limit: Option<usize>,
    row_limit: usize,
    timeout: Option<Duration>,
    stored: impl FnOnce(&str) -> Option<String>,
    persist: Option<Persist>,
) -> Result<AgentOutput, String> {
    if !record.agent_access {
        return Err(format!(
            "Agent access is off for {:?}. Turn on agent access in its connection dialog to let \
             `bb db query` use it.",
            record.name
        ));
    }
    let recorder = persist
        .and_then(|p| Recorder::new(p, &record.id, Source::Agent, sql, record.database.clone()));
    let failed = |error: String| {
        if let Some(recorder) = &recorder {
            recorder.fail(&error);
        }
        error
    };
    if let Some(reason) = refusal(sql, record.engine) {
        return Err(failed(reason));
    }
    let row_limit = row_limit.max(1);
    let limit = limit.unwrap_or(row_limit).clamp(1, row_limit);
    let name = record.name.clone();
    let record = ConnectionRecord {
        read_only: true,
        ..record
    };
    let pane = format!("agent:{}", NEXT_PANE.fetch_add(1, Ordering::SeqCst));

    state
        .connect(&pane, record, None, None, stored)
        .map_err(|e| failed(connect_error(&name, e)))?;
    let result = run_and_format(state, &pane, sql, format, limit, timeout, recorder.as_ref())
        .map_err(failed);
    state.disconnect(&pane);
    result
}

fn connect_error(name: &str, error: String) -> String {
    if error == NEEDS_PASSWORD {
        return format!(
            "{name:?} needs a password the app does not hold. Connect to it once in a Database \
             pane, or save its password in the connection dialog."
        );
    }
    match error.strip_prefix(AUTH_FAILED_PREFIX) {
        Some(rest) => format!("The server rejected the password for {name:?}{rest}"),
        None => error,
    }
}

fn run_and_format(
    state: &DatabaseState,
    pane: &str,
    sql: &str,
    format: ExportFormat,
    limit: usize,
    timeout: Option<Duration>,
    recorder: Option<&Recorder>,
) -> Result<AgentOutput, String> {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let mut emit: Emit = Arc::new(move |event| {
        let _ = tx.lock_or_recover().send(event);
    });
    if let Some(recorder) = recorder {
        emit = recorder.wrap(emit);
    }
    let options = RunOptions {
        limit,
        max_rows: limit,
    };
    let run_id = state.run(pane, sql.to_string(), options, timeout, emit)?;

    let mut results = 0;
    let mut truncated = false;
    let mut failed = false;
    let mut notes = Vec::new();
    // Runs are asynchronous on some engines, so this waits for `done`. A closed channel means
    // the session went away without one.
    while let Ok(event) = rx.recv() {
        match event {
            RunEvent::ResultStart { result_index, .. } => results = results.max(result_index + 1),
            RunEvent::ResultEnd { more, .. } => truncated |= more,
            RunEvent::Message { text } => notes.push(text),
            RunEvent::Error { message, .. } => {
                failed = true;
                notes.push(format!("Error: {message}"));
            }
            RunEvent::Done { .. } => break,
            RunEvent::Rows { .. } => {}
        }
    }

    let mut parts = Vec::new();
    for i in 0..results {
        // A result the session did not keep (none, on an engine error mid-run) is skipped.
        if let Ok((text, _)) = state.export(&run_id, i, format, None) {
            parts.push(text);
        }
    }
    if !notes.is_empty() {
        parts.push(notes.join("\n"));
    }
    Ok(AgentOutput {
        output: parts.join("\n\n"),
        truncated,
        failed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mysql_refusal(sql: &str) -> Option<String> {
        refusal(sql, Engine::Mysql)
    }

    #[test]
    fn mysql_reads_are_allowed() {
        for sql in [
            "SELECT 1",
            "select * from shop.orders where id = 3; SHOW TABLES",
            "WITH t AS (SELECT 1) SELECT * FROM t",
            "EXPLAIN SELECT 1",
        ] {
            assert_eq!(mysql_refusal(sql), None, "{sql}");
        }
    }

    #[test]
    fn mysql_writes_are_refused() {
        for sql in [
            "INSERT INTO t VALUES (1)",
            "SELECT 1; DELETE FROM t",
            // A version comment executes its body on MySQL.
            "/*!50000 DROP TABLE t */",
        ] {
            let reason = mysql_refusal(sql).unwrap_or_default();
            assert!(
                reason.contains("has a statement that writes"),
                "{sql}: {reason}"
            );
        }
    }

    #[test]
    fn mysql_session_and_transaction_statements_are_refused() {
        for (sql, keyword) in [
            ("SET SESSION TRANSACTION READ WRITE", "SET"),
            ("SELECT 1; SET SESSION transaction_read_only = 0", "SET"),
            ("START TRANSACTION READ WRITE", "START"),
            ("begin", "BEGIN"),
            ("COMMIT", "COMMIT"),
            ("ROLLBACK", "ROLLBACK"),
            ("CALL purge_orders()", "CALL"),
            ("PREPARE s FROM 'DELETE FROM t'", "PREPARE"),
            ("EXECUTE s", "EXECUTE"),
        ] {
            let reason = mysql_refusal(sql).unwrap_or_default();
            assert!(
                reason.contains("Agents can only read")
                    && (reason.contains(keyword) || reason.contains("writes")),
                "{sql}: {reason}"
            );
        }
    }

    #[test]
    fn mysql_keywords_do_not_leak_to_other_engines() {
        // `SET` is a Postgres session keyword too, but SQL Server and SQLite have no such list.
        assert!(refusal("SET NOCOUNT ON", Engine::Sqlserver).is_none());
        assert!(refusal("PREPARE x", Engine::Sqlite).is_none());
    }
}
