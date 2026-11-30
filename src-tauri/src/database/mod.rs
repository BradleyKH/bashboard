//! The Database pane's core: one session per pane, each behind the `Session` trait, with one
//! module per engine (docs/design/database.md section 3.36).

pub mod commands;
mod sqlite;
pub mod types;

use std::sync::Arc;

pub use types::*;

/// Receives a run's events in order, on whatever thread the engine reads on.
pub type EventSink = Box<dyn FnMut(RunEvent) + Send>;

/// Stops whatever its session is running. Shared so a cancel command or a query timeout can call
/// it from any thread while the run holds the session.
pub trait Interrupter: Send + Sync {
    fn interrupt(&self);
}

#[derive(Debug, Clone, Copy)]
pub struct RunOptions {
    /// Rows read from each result set before stopping (`database.rowLimit`).
    pub limit: usize,
    /// The most rows of each result set the session keeps for the cell viewer and export
    /// (`database.maxRows`).
    pub max_rows: usize,
}

/// One pane's open connection. `run` and `fetch_more` queue their work and return; the sink sees
/// the events and ends with `done`, so a caller that must wait (a query timeout, a test) waits on
/// that.
pub trait Session: Send + Sync {
    fn info(&self) -> SessionInfo;

    /// Runs a script, replacing the previous run's kept results and closing any cursor it left
    /// open.
    fn run(&self, script: String, options: RunOptions, sink: EventSink) -> Result<(), String>;

    /// Continues the result set that stopped at the limit, reading up to `limit` more rows. Ends
    /// with `resultEnd` and `done`, or with `error` and `done` when that cursor is gone.
    fn fetch_more(&self, result_index: usize, limit: usize, sink: EventSink) -> Result<(), String>;

    /// Whether a transaction is open, as of the end of the last run or fetch.
    fn in_transaction(&self) -> bool;

    fn interrupter(&self) -> Arc<dyn Interrupter>;

    /// The whole value of a cell of the last run, for the cell viewer. None when the run did not
    /// keep that cell (out of range, or past `max_rows`).
    fn cell_value(&self, result_index: usize, row: usize, col: usize) -> Option<CellValue>;

    /// Closes the connection. Dropping the session does the same.
    fn close(&self);
}

/// Opens a session on a connection. `password` is used only by engines and auth modes that take
/// one.
pub fn open_session(
    connection: &ConnectionRecord,
    password: Option<String>,
) -> Result<Box<dyn Session>, String> {
    connection.validate()?;
    match connection.engine {
        Engine::Sqlite => {
            let _ = password;
            Ok(Box::new(sqlite::SqliteSession::open(connection)?))
        }
        Engine::Postgres | Engine::Sqlserver | Engine::Mysql => {
            Err("This database engine is not supported yet.".into())
        }
    }
}
