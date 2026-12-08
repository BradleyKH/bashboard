//! The Database pane's core: one session per pane, each behind the `Session` trait, with one
//! module per engine (docs/design/database.md section 3.36).

pub mod classify;
pub mod commands;
pub mod conn_string;
pub mod export;
pub mod history;
mod mysql;
mod postgres;
pub mod repo_scan;
pub mod resolve;
mod sqlite;
mod sqlserver;
mod tls;
mod token;
pub mod types;

use std::sync::Arc;

pub use types::*;

/// Receives a run's events in order, on whatever thread the engine reads on.
pub type EventSink = Box<dyn FnMut(RunEvent) + Send>;

/// Receives each row of a drained cursor whole, in order. An error stops the drain.
pub type RowSink = Box<dyn FnMut(Vec<FullCell>) -> Result<(), String> + Send>;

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

    /// Continues the open cursor of `result_index` to its end, handing each row to `rows` as whole
    /// values: never cut, never kept, never sent as `rows` events. A `rows` error (a full disk)
    /// stops the drain and is reported as an `error` event; an interrupt stops it with
    /// `done { cancelled: true }`. The cursor is closed at the end in every case. The sink sees
    /// no `resultStart`, `rows`, or `resultEnd`, only `message`, `error`, and `done`. A closed or
    /// unknown cursor answers like `fetch_more`. A cursor that has read past the kept rows (rows
    /// streamed beyond `max_rows`) is refused with `error` and `done` before anything is read,
    /// since those rows are gone and an export of kept plus drained rows would skip them.
    fn drain(&self, result_index: usize, rows: RowSink, sink: EventSink) -> Result<(), String> {
        let _ = (result_index, rows, sink);
        Err("This engine cannot export past the kept rows.".into())
    }

    /// Whether a transaction is open, as of the end of the last run or fetch.
    fn in_transaction(&self) -> bool;

    fn interrupter(&self) -> Arc<dyn Interrupter>;

    /// The whole value of a cell of the last run, for the cell viewer. None when the run did not
    /// keep that cell (out of range, or past `max_rows`).
    fn cell_value(&self, result_index: usize, row: usize, col: usize) -> Option<CellValue>;

    /// The children of the schema node at `path` (`[]` for the root). Blocking; the commands call
    /// it from a blocking task, on a metadata session rather than a pane's.
    fn schema(&self, path: &[String]) -> Result<Vec<SchemaNode>, String>;

    /// Every kept row of a result of the last run, each cut value whole, for export. None when
    /// the run has no such result.
    fn result_snapshot(&self, result_index: usize) -> Option<ResultSnapshot>;

    /// Moves the session to another database on the same server. SQL Server and MySQL run `USE`;
    /// PostgreSQL returns an error and the commands reconnect instead, and SQLite has none.
    fn switch_database(&self, name: &str) -> Result<(), String>;

    /// Closes the connection. Dropping the session does the same.
    fn close(&self);
}

/// Opens a session on a connection. `credential` is used only by engines and auth modes that take
/// one; `database` overrides the record's.
pub fn open_session(
    connection: &ConnectionRecord,
    credential: Option<Credential>,
    database: Option<String>,
) -> Result<Box<dyn Session>, String> {
    connection.validate()?;
    match connection.engine {
        Engine::Sqlite => Ok(Box::new(sqlite::SqliteSession::open(connection)?)),
        Engine::Postgres => postgres::open(connection, credential, database),
        Engine::Sqlserver => sqlserver::open(connection, credential, database),
        Engine::Mysql => mysql::open(connection, credential, database),
    }
}
