//! The MySQL engine (docs/design/database.md section 3.36), on `mysql_async`, serving MySQL 5.7
//! and later and MariaDB 10.5 and later under one `mysql` engine. Each session owns its
//! connection on a dedicated thread running a current-thread runtime and fed by a command queue,
//! as SQL Server's does and for the same reason: a result stopped at the row limit keeps its
//! unread rows open between `run` and `fetch_more`, and that result borrows the connection.
//!
//! `mysql_async` keeps an unread result on the connection when its `QueryResult` is dropped, and
//! a fresh `QueryResult` over the connection resumes it, so a held cursor is only the bookkeeping
//! for that result. Any other query reads the rest through first; the session does that itself
//! (`settle`) so an error in the leftover rows never lands on the next query.
//!
//! Cancel sends `KILL QUERY` through a second connection, from the app's runtime since the
//! session's own is busy with the run, and closes the connection when the run has not stopped
//! within `CANCEL_GRACE`.

mod connect;
#[cfg(test)]
mod live_tests;
mod schema;
mod script;
mod values;

use std::collections::HashMap;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::task::Poll;
use std::thread;
use std::time::{Duration, Instant};

use mysql_async::consts::StatusFlags;
use mysql_async::prelude::Queryable;
use mysql_async::{Column as MyColumn, Conn, Opts, QueryResult, Row, TextProtocol, Value};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{
    Cell, CellValue, Column, ConnectionRecord, Credential, EventSink, FullCell, Interrupter,
    ResultSnapshot, RowSink, RunEvent, RunOptions, SchemaNode, Session, SessionInfo,
};
pub(crate) use connect::is_auth_failure;
use script::Statement;
use values::Full;

/// An open cursor nobody fetches from is dropped after this long.
const CURSOR_IDLE: Duration = Duration::from_secs(10 * 60);
/// How long `KILL QUERY` gets before the connection is closed instead.
const CANCEL_GRACE: Duration = Duration::from_secs(5);
/// A clean `COM_QUIT` on close is a courtesy; a server that does not take it in time is dropped.
const QUIT_TIMEOUT: Duration = Duration::from_secs(2);
const ROWS_PER_EVENT: usize = 200;
const CLOSED: &str = "The MySQL connection is closed.";
const NOT_KEPT: &str = "Rows past database.maxRows were not kept; run the query again to save all rows.";
/// The server's error number for a statement stopped by `KILL QUERY` (`ER_QUERY_INTERRUPTED`).
const QUERY_INTERRUPTED: u16 = 1317;

/// Opens a session on `connection`, in `database` when given (else the record's). Blocks while
/// connecting.
pub fn open(
    connection: &ConnectionRecord,
    credential: Option<Credential>,
    database: Option<String>,
) -> Result<Box<dyn Session>, String> {
    Ok(Box::new(MysqlSession::start(connection.clone(), credential, database)?))
}

enum Command {
    Run { script: String, options: RunOptions, sink: EventSink },
    FetchMore { result_index: usize, limit: usize, sink: EventSink },
    Drain { result_index: usize, rows: RowSink, sink: EventSink },
    Schema { path: Vec<String>, reply: mpsc::Sender<Result<Vec<SchemaNode>, String>> },
    Use { name: String, reply: mpsc::Sender<Result<(), String>> },
    Close,
}

struct KeptResult {
    columns: Vec<Column>,
    rows: Vec<Vec<Cell>>,
    full: HashMap<(usize, usize), Full>,
}

/// State the session thread writes and the session's callers read without queueing behind a run.
struct Shared {
    results: Mutex<Vec<KeptResult>>,
    in_transaction: AtomicBool,
    /// Set from a run's or fetch's submission until its `done`, so a late cancel does not land on
    /// the next run.
    busy: AtomicBool,
    /// Counts submissions, so a cancel's delayed close applies only to the run it was for.
    generation: AtomicU64,
    cancel_requested: AtomicBool,
    /// Set when the connection must go at once (a cancel past its grace, or a close mid-run); the
    /// thread drops whatever it is waiting on and the connection.
    kill: AtomicBool,
    wake: Notify,
    /// The connection is gone, so `run` and `fetch_more` fail at once and the commands reopen.
    closed: AtomicBool,
    database: Mutex<String>,
}

impl Shared {
    fn kill(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.kill.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    fn results(&self) -> MutexGuard<'_, Vec<KeptResult>> {
        self.results.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn database(&self) -> MutexGuard<'_, String> {
        self.database.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn cancelling(&self) -> bool {
        self.cancel_requested.load(Ordering::SeqCst)
    }
}

struct MysqlInterrupter {
    shared: Arc<Shared>,
    /// The session's own connect options, so the `KILL QUERY` connection has the same TLS and
    /// credential.
    opts: Opts,
    connection_id: u32,
}

impl Interrupter for MysqlInterrupter {
    fn interrupt(&self) {
        if !self.shared.busy.load(Ordering::SeqCst) {
            return;
        }
        self.shared.cancel_requested.store(true, Ordering::SeqCst);
        let generation = self.shared.generation.load(Ordering::SeqCst);
        let (opts, id) = (self.opts.clone(), self.connection_id);
        tauri::async_runtime::spawn(async move {
            let _ = connect::kill_query(&opts, id).await;
        });
        // Timed apart from the kill, whose own connect can take its full timeout.
        let shared = self.shared.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(CANCEL_GRACE).await;
            // A server too busy to act on the kill (or a proxy that drops it) still frees the
            // pane: closing the socket ends the run, and the next run reconnects.
            if shared.busy.load(Ordering::SeqCst) && shared.generation.load(Ordering::SeqCst) == generation {
                shared.kill();
            }
        });
    }
}

pub struct MysqlSession {
    tx: UnboundedSender<Command>,
    server_version: String,
    shared: Arc<Shared>,
    interrupter: Arc<MysqlInterrupter>,
}

/// What the session thread hands back once connected.
struct Ready {
    server_version: String,
    opts: Opts,
    connection_id: u32,
}

impl MysqlSession {
    fn start(
        record: ConnectionRecord,
        credential: Option<Credential>,
        database: Option<String>,
    ) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            results: Mutex::new(Vec::new()),
            in_transaction: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            cancel_requested: AtomicBool::new(false),
            kill: AtomicBool::new(false),
            wake: Notify::new(),
            closed: AtomicBool::new(false),
            database: Mutex::new(String::new()),
        });
        let (tx, rx) = unbounded_channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<Ready, String>>();
        let worker_shared = shared.clone();
        thread::Builder::new()
            .name("db-mysql".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(runtime) => runtime,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("Could not start the database thread: {e}")));
                        return;
                    }
                };
                runtime.block_on(async move {
                    match startup(&record, credential, database, &worker_shared).await {
                        Ok((conn, ready)) => {
                            if ready_tx.send(Ok(ready)).is_ok() {
                                worker(conn, rx, &worker_shared).await;
                            }
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                        }
                    }
                });
            })
            .map_err(|e| format!("Could not start the database thread: {e}"))?;
        let ready = ready_rx
            .recv()
            .map_err(|_| "The MySQL connection stopped unexpectedly.".to_string())??;
        let interrupter = Arc::new(MysqlInterrupter {
            shared: shared.clone(),
            opts: ready.opts,
            connection_id: ready.connection_id,
        });
        Ok(MysqlSession { tx, server_version: ready.server_version, shared, interrupter })
    }

    /// Queues a run, fetch, or drain, marking the session busy until its `done`.
    fn submit(&self, command: Command) -> Result<(), String> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(CLOSED.into());
        }
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.cancel_requested.store(false, Ordering::SeqCst);
        self.shared.busy.store(true, Ordering::SeqCst);
        self.tx.send(command).map_err(|_| {
            self.shared.busy.store(false, Ordering::SeqCst);
            CLOSED.to_string()
        })
    }

    fn request(&self, command: Command) -> Result<(), String> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(CLOSED.into());
        }
        self.tx.send(command).map_err(|_| CLOSED.to_string())
    }
}

/// Connects, applies `readOnly`, and reads the session's database.
async fn startup(
    record: &ConnectionRecord,
    credential: Option<Credential>,
    database: Option<String>,
    shared: &Shared,
) -> Result<(Conn, Ready), String> {
    let (mut conn, flavor) = connect::connect(record, credential, database).await?;
    if record.read_only {
        conn.query_drop("SET SESSION TRANSACTION READ ONLY")
            .await
            .map_err(|e| format!("Could not make the session read-only: {e}"))?;
    }
    let row: Option<Row> = conn
        .query_first("SELECT DATABASE()")
        .await
        .map_err(|e| format!("Could not read the current database: {e}"))?;
    *shared.database() = database_name(row.as_ref().and_then(|r| r.as_ref(0)));
    let ready = Ready { server_version: flavor.server_version, opts: conn.opts().clone(), connection_id: conn.id() };
    Ok((conn, ready))
}

impl Session for MysqlSession {
    fn info(&self) -> SessionInfo {
        SessionInfo {
            server_version: self.server_version.clone(),
            database: self.shared.database().clone(),
            // A query can turn `SET SESSION TRANSACTION READ ONLY` off again, so the pane does
            // not show the lock.
            read_only_enforced: false,
            in_transaction: self.in_transaction(),
            databases: true,
        }
    }

    fn run(&self, script: String, options: RunOptions, sink: EventSink) -> Result<(), String> {
        self.submit(Command::Run { script, options, sink })
    }

    fn fetch_more(&self, result_index: usize, limit: usize, sink: EventSink) -> Result<(), String> {
        self.submit(Command::FetchMore { result_index, limit, sink })
    }

    fn drain(&self, result_index: usize, rows: RowSink, sink: EventSink) -> Result<(), String> {
        self.submit(Command::Drain { result_index, rows, sink })
    }

    fn in_transaction(&self) -> bool {
        self.shared.in_transaction.load(Ordering::SeqCst)
    }

    fn interrupter(&self) -> Arc<dyn Interrupter> {
        self.interrupter.clone()
    }

    fn cell_value(&self, result_index: usize, row: usize, col: usize) -> Option<CellValue> {
        let results = self.shared.results();
        let kept = results.get(result_index)?;
        if let Some(full) = kept.full.get(&(row, col)) {
            return Some(match full {
                Full::Text(text) => CellValue { text: Some(text.clone()), binary: false },
                Full::Binary(bytes) => CellValue { text: Some(values::hex(bytes)), binary: true },
            });
        }
        Some(match kept.rows.get(row)?.get(col)? {
            Cell::Null => CellValue { text: None, binary: false },
            Cell::Bool(b) => CellValue { text: Some(b.to_string()), binary: false },
            Cell::Number(n) => CellValue { text: Some(n.to_string()), binary: false },
            Cell::Text(text) => CellValue { text: Some(text.clone()), binary: false },
            // A cut cell with no kept full value is binary short enough that its hex is whole.
            Cell::Cut(cut) => CellValue { text: Some(cut.cut.clone()), binary: cut.binary },
        })
    }

    fn schema(&self, path: &[String]) -> Result<Vec<SchemaNode>, String> {
        let (reply, answer) = mpsc::channel();
        self.request(Command::Schema { path: path.to_vec(), reply })?;
        answer.recv().map_err(|_| CLOSED.to_string())?
    }

    fn result_snapshot(&self, result_index: usize) -> Option<ResultSnapshot> {
        let results = self.shared.results();
        let kept = results.get(result_index)?;
        let rows = kept
            .rows
            .iter()
            .enumerate()
            .map(|(r, row)| {
                row.iter()
                    .enumerate()
                    .map(|(c, cell)| values::whole(cell.clone(), kept.full.get(&(r, c)).cloned()))
                    .collect()
            })
            .collect();
        Some(ResultSnapshot { columns: kept.columns.clone(), rows })
    }

    fn switch_database(&self, name: &str) -> Result<(), String> {
        let (reply, answer) = mpsc::channel();
        self.request(Command::Use { name: name.to_string(), reply })?;
        answer.recv().map_err(|_| CLOSED.to_string())?
    }

    fn close(&self) {
        // A run in flight is cut off; an idle connection gets a clean quit from the thread.
        if self.shared.busy.load(Ordering::SeqCst) {
            self.shared.kill();
        } else {
            self.shared.closed.store(true, Ordering::SeqCst);
        }
        let _ = self.tx.send(Command::Close);
    }
}

impl Drop for MysqlSession {
    fn drop(&mut self) {
        self.close();
    }
}

async fn worker(mut conn: Conn, mut rx: UnboundedReceiver<Command>, shared: &Shared) {
    // The last run's result stopped at the limit, its unread rows still on the connection.
    let mut held: Option<Cursor> = None;
    loop {
        if shared.kill.load(Ordering::SeqCst) {
            break;
        }
        let next = if held.is_some() {
            match tokio::time::timeout(CURSOR_IDLE, rx.recv()).await {
                Err(_) => {
                    // The next command reads the leftover through (`settle`).
                    held = None;
                    continue;
                }
                Ok(next) => next,
            }
        } else {
            rx.recv().await
        };
        let Some(command) = next else { break };
        match command {
            Command::Close => break,
            Command::Run { script, options, sink } => {
                held = run_script(&mut conn, shared, &script, options, sink).await;
            }
            Command::FetchMore { result_index, limit, sink } => match held.take() {
                Some(cursor) if cursor.current.index == result_index => {
                    held = fetch(&mut conn, shared, cursor, limit, sink).await;
                }
                other => {
                    held = other;
                    cursor_gone(shared, result_index, sink);
                }
            },
            Command::Drain { result_index, rows, sink } => match held.take() {
                Some(cursor) if cursor.current.index == result_index => {
                    drain(&mut conn, shared, cursor, rows, sink).await;
                }
                other => {
                    held = other;
                    cursor_gone(shared, result_index, sink);
                }
            },
            Command::Schema { path, reply } => {
                held = None;
                let nodes = match settle(&mut conn, shared).await {
                    Ok(()) => schema::children(&mut conn, &path).await,
                    Err(lost) => Err(lost.unwrap_or_else(|| CLOSED.into())),
                };
                if conn.is_disconnected() {
                    shared.closed.store(true, Ordering::SeqCst);
                }
                let _ = reply.send(nodes);
            }
            Command::Use { name, reply } => {
                held = None;
                let _ = reply.send(use_database(&mut conn, shared, &name).await);
            }
        }
        if shared.closed.load(Ordering::SeqCst) {
            break;
        }
    }
    let killed = shared.kill.load(Ordering::SeqCst);
    // Commands that slipped in after the connection went still get an answer, so no run waits
    // forever for its `done`.
    shared.closed.store(true, Ordering::SeqCst);
    rx.close();
    while let Ok(command) = rx.try_recv() {
        match command {
            Command::Run { mut sink, .. } | Command::FetchMore { mut sink, .. } | Command::Drain { mut sink, .. } => {
                let message = format!("{CLOSED} The next run reconnects.");
                sink(RunEvent::Error { message, code: None, offset: None });
                finish(shared, &mut sink, Instant::now(), false);
            }
            Command::Schema { reply, .. } => {
                let _ = reply.send(Err(CLOSED.into()));
            }
            Command::Use { reply, .. } => {
                let _ = reply.send(Err(CLOSED.into()));
            }
            Command::Close => {}
        }
    }
    // A killed connection is only dropped: its socket closes when the runtime stops.
    if !killed {
        let _ = tokio::time::timeout(QUIT_TIMEOUT, conn.disconnect()).await;
    }
}

/// Awaits `future` unless the connection is killed first, in which case it is dropped and the
/// answer is None.
async fn cancellable<F: Future>(shared: &Shared, future: F) -> Option<F::Output> {
    let mut future = pin!(future);
    let mut woken = pin!(shared.wake.notified());
    poll_fn(|cx| {
        // Polling `woken` registers this task for the kill's wake-up; the flag is set before the
        // notify, so checking it after catches a kill that came first.
        if woken.as_mut().poll(cx).is_ready() || shared.kill.load(Ordering::SeqCst) {
            return Poll::Ready(None);
        }
        future.as_mut().poll(cx).map(Some)
    })
    .await
}

/// Reads through whatever an earlier result left unread, ignoring its server errors. `Err(None)`
/// when the connection was killed, `Err(Some(message))` when it failed (and is marked closed).
async fn settle(conn: &mut Conn, shared: &Shared) -> Result<(), Option<String>> {
    // After a server error nothing of that response remains, so a second pass ends at once.
    for _ in 0..2 {
        match cancellable(shared, QueryResult::<'_, '_, TextProtocol>::new(&mut *conn).drop_result()).await {
            None => return Err(None),
            Some(Ok(())) => return Ok(()),
            Some(Err(mysql_async::Error::Server(_))) => {}
            Some(Err(e)) => {
                shared.closed.store(true, Ordering::SeqCst);
                return Err(Some(e.to_string()));
            }
        }
    }
    Ok(())
}

async fn use_database(conn: &mut Conn, shared: &Shared, name: &str) -> Result<(), String> {
    settle(conn, shared).await.map_err(|lost| lost.unwrap_or_else(|| CLOSED.into()))?;
    match cancellable(shared, conn.query_drop(use_statement(name))).await {
        None => Err(CLOSED.into()),
        Some(Ok(())) => {
            *shared.database() = name.to_string();
            Ok(())
        }
        Some(Err(mysql_async::Error::Server(e))) => Err(e.message),
        Some(Err(e)) => {
            shared.closed.store(true, Ordering::SeqCst);
            Err(e.to_string())
        }
    }
}

/// `USE` for `name`, with backticks in it doubled.
fn use_statement(name: &str) -> String {
    format!("USE `{}`", name.replace('`', "``"))
}

/// The database a `USE` statement names, for any other statement None. Leading whitespace and
/// comments are skipped; a backtick name has its doubled backticks undone.
fn use_target(statement: &str) -> Option<String> {
    let mut rest = statement;
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("/*") {
            rest = after.split_once("*/")?.1;
        } else if rest.starts_with("-- ") || rest.starts_with('#') {
            rest = rest.split_once('\n')?.1;
        } else {
            break;
        }
    }
    let word = rest.get(..3).filter(|w| w.eq_ignore_ascii_case("use"))?;
    let rest = &rest[word.len()..];
    if !rest.starts_with(|c: char| c.is_whitespace() || c == '`') {
        return None;
    }
    let rest = rest.trim_start();
    let name = match rest.strip_prefix('`') {
        Some(quoted) => {
            let mut name = String::new();
            let mut chars = quoted.chars().peekable();
            loop {
                match chars.next()? {
                    '`' if chars.peek() == Some(&'`') => {
                        chars.next();
                        name.push('`');
                    }
                    '`' => break,
                    c => name.push(c),
                }
            }
            name
        }
        None => rest.split(|c: char| c.is_whitespace() || c == ';').next()?.to_string(),
    };
    (!name.is_empty()).then_some(name)
}

/// `SELECT DATABASE()`'s value: NULL (no database chosen) is empty.
fn database_name(value: Option<&Value>) -> String {
    match value {
        Some(Value::Bytes(bytes)) => String::from_utf8_lossy(bytes).into_owned(),
        _ => String::new(),
    }
}

/// How reading a statement's response, or a fetch or drain of it, stopped.
enum Step {
    /// The response is fully read.
    Ended,
    /// A result reached the limit with rows left, in the script's last statement, so its unread
    /// rows stay on the connection for Fetch more.
    Held(Cursor),
    /// An error, already streamed. A server error keeps the connection; any other marked it
    /// closed.
    Failed,
    /// `KILL QUERY` stopped it, or a cancel came between rows; the connection stays.
    Cancelled,
    /// The connection was killed.
    Killed,
}

/// The result being read: its index, every row read from it so far, and rows taken toward the
/// current run's or fetch's limit.
struct Current {
    index: usize,
    read: u64,
    taken: usize,
}

/// A held result: where it stands, the row read past the limit (which shows rows remain; the
/// next fetch starts with it), and what reading the rest of its statement needs.
struct Cursor {
    current: Current,
    lookahead: Vec<(Cell, Option<Full>)>,
    statement: Statement,
    max_rows: usize,
    next_index: usize,
}

/// Turns a run's results into events and kept rows.
struct Reader {
    limit: usize,
    max_rows: usize,
    next_index: usize,
    /// Only the script's last statement can hold a result open; any other must be read through
    /// so the next statement can run on the connection.
    last: bool,
    pending: Vec<Vec<Cell>>,
}

impl Reader {
    fn new(limit: usize, max_rows: usize, next_index: usize) -> Self {
        Reader { limit: limit.max(1), max_rows, next_index, last: false, pending: Vec::new() }
    }

    fn start(&mut self, columns: &[MyColumn], sink: &mut EventSink, shared: &Shared) -> Current {
        let index = self.next_index;
        self.next_index += 1;
        let columns: Vec<Column> = columns.iter().map(values::column_of).collect();
        sink(RunEvent::ResultStart { result_index: index, columns: columns.clone() });
        shared.results().push(KeptResult { columns, rows: Vec::new(), full: HashMap::new() });
        Current { index, read: 0, taken: 0 }
    }

    fn flush(&mut self, current: &Current, sink: &mut EventSink) {
        if !self.pending.is_empty() {
            sink(RunEvent::Rows { result_index: current.index, rows: std::mem::take(&mut self.pending) });
        }
    }

    fn end(&mut self, current: Current, sink: &mut EventSink, more: bool) {
        self.flush(&current, sink);
        sink(RunEvent::ResultEnd { result_index: current.index, row_count: current.read, more });
    }

    fn keep(&mut self, current: &mut Current, row: Vec<(Cell, Option<Full>)>, sink: &mut EventSink, shared: &Shared) {
        let mut results = shared.results();
        let kept = results.get_mut(current.index).filter(|k| k.rows.len() < self.max_rows);
        let mut cells = Vec::with_capacity(row.len());
        match kept {
            Some(kept) => {
                let row_number = kept.rows.len();
                for (col, (cell, full)) in row.into_iter().enumerate() {
                    if let Some(full) = full {
                        kept.full.insert((row_number, col), full);
                    }
                    cells.push(cell);
                }
                kept.rows.push(cells.clone());
            }
            None => cells.extend(row.into_iter().map(|(cell, _)| cell)),
        }
        drop(results);
        current.read += 1;
        current.taken += 1;
        self.pending.push(cells);
        if self.pending.len() == ROWS_PER_EVENT {
            self.flush(current, sink);
        }
    }
}

fn cells(row: &Row) -> Vec<(Cell, Option<Full>)> {
    row.columns_ref()
        .iter()
        .enumerate()
        .map(|(i, column)| values::convert(column, row.as_ref(i).unwrap_or(&Value::NULL)))
        .collect()
}

fn whole_cells(row: &Row) -> Vec<FullCell> {
    row.columns_ref()
        .iter()
        .enumerate()
        .map(|(i, column)| values::convert_whole(column, row.as_ref(i).unwrap_or(&Value::NULL)))
        .collect()
}

async fn run_script(
    conn: &mut Conn,
    shared: &Shared,
    script: &str,
    options: RunOptions,
    mut sink: EventSink,
) -> Option<Cursor> {
    let started = Instant::now();
    shared.results().clear();
    let statements = script::split(script);
    let last = statements.len().saturating_sub(1);
    let mut reader = Reader::new(options.limit, options.max_rows, 0);
    // A cursor the previous run held is read through first.
    let mut step = match settle(conn, shared).await {
        Ok(()) => Step::Ended,
        Err(None) => Step::Killed,
        Err(Some(message)) => {
            sink(RunEvent::Error { message: format!("{message} The next run reconnects."), code: None, offset: None });
            Step::Failed
        }
    };
    for (i, statement) in statements.into_iter().enumerate() {
        if !matches!(step, Step::Ended) {
            break;
        }
        if shared.cancelling() {
            step = Step::Cancelled;
            break;
        }
        reader.last = i == last;
        step = run_statement(conn, shared, &mut reader, statement, &mut sink).await;
    }
    conclude(conn, shared, sink, started, step).await
}

async fn run_statement(
    conn: &mut Conn,
    shared: &Shared,
    reader: &mut Reader,
    statement: Statement,
    sink: &mut EventSink,
) -> Step {
    // A `USE` names the database before the refresh at the end of the run, which a result held
    // open for Fetch more skips.
    let used = use_target(&statement.text);
    // Exactly one statement per query, since multi-statements cannot be turned off.
    match cancellable(shared, async { conn.query_iter(statement.text.as_str()).await.map(drop) }).await {
        None => return Step::Killed,
        Some(Err(e)) => return report(sink, shared, &statement, e),
        Some(Ok(())) => {}
    }
    let step = read_sets(conn, shared, reader, sink, statement, None).await;
    if let (Some(name), Step::Ended) = (used, &step) {
        *shared.database() = name;
    }
    after_statement(conn, shared, sink, step).await
}

/// Reads a statement's response from where it stands: the rest of `current` when resuming a held
/// result, then each later result set and OK packet. A `CALL` sends several.
async fn read_sets(
    conn: &mut Conn,
    shared: &Shared,
    reader: &mut Reader,
    sink: &mut EventSink,
    statement: Statement,
    mut current: Option<Current>,
) -> Step {
    let mut result = QueryResult::<'_, '_, TextProtocol>::new(&mut *conn);
    // Reading past the end of a result that hit the limit but cannot stay open.
    let mut skipping = false;
    // A `CALL` ends with an OK packet after its result sets, whose "0 rows affected" says nothing.
    let mut after_set = current.is_some();
    loop {
        if current.is_some() || skipping {
            if shared.cancelling() {
                if let Some(current) = current.take() {
                    reader.end(current, sink, false);
                }
                return Step::Cancelled;
            }
            let next = cancellable(shared, result.next()).await;
            let row = match next {
                None => {
                    if let Some(current) = current.take() {
                        reader.end(current, sink, false);
                    }
                    return Step::Killed;
                }
                Some(Err(e)) => {
                    if let Some(current) = current.take() {
                        reader.end(current, sink, false);
                    }
                    return report(sink, shared, &statement, e);
                }
                // The set ended; the next one, if any, is now the pending result.
                Some(Ok(None)) => {
                    if let Some(current) = current.take() {
                        reader.end(current, sink, false);
                    }
                    skipping = false;
                    continue;
                }
                Some(Ok(Some(row))) => row,
            };
            let Some(cur) = current.as_mut() else { continue };
            let row = cells(&row);
            if cur.taken < reader.limit {
                reader.keep(cur, row, sink, shared);
                continue;
            }
            let Some(cur) = current.take() else { continue };
            if reader.last {
                reader.flush(&cur, sink);
                sink(RunEvent::ResultEnd { result_index: cur.index, row_count: cur.read, more: true });
                return Step::Held(Cursor {
                    current: cur,
                    lookahead: row,
                    statement,
                    max_rows: reader.max_rows,
                    next_index: reader.next_index,
                });
            }
            let index = cur.index;
            reader.end(cur, sink, false);
            sink(RunEvent::Message { text: limit_message(index, reader.limit) });
            skipping = true;
            continue;
        }
        match result.columns() {
            Some(columns) if !columns.is_empty() => {
                current = Some(reader.start(&columns, sink, shared));
                after_set = true;
            }
            // An OK packet: a statement without a result set, or the end of a `CALL`.
            Some(_) => {
                let affected = result.affected_rows();
                if !(after_set && affected == 0) {
                    sink(RunEvent::Message { text: rows_affected(affected) });
                }
                match cancellable(shared, result.next()).await {
                    None => return Step::Killed,
                    Some(Err(e)) => return report(sink, shared, &statement, e),
                    Some(Ok(_)) => {}
                }
            }
            // Nothing pending, or an error a `CALL` sent after its earlier results, which `next`
            // returns.
            None => {
                return match cancellable(shared, result.next()).await {
                    None => Step::Killed,
                    Some(Err(e)) => report(sink, shared, &statement, e),
                    Some(Ok(_)) => Step::Ended,
                };
            }
        }
    }
}

/// After a statement's response is read: its transaction state and, when it ended with warnings,
/// their text.
async fn after_statement(conn: &mut Conn, shared: &Shared, sink: &mut EventSink, step: Step) -> Step {
    note_transaction(conn, shared);
    if !matches!(step, Step::Ended) || conn.get_warnings() == 0 {
        return step;
    }
    match cancellable(shared, conn.query::<Row, _>("SHOW WARNINGS")).await {
        None => Step::Killed,
        Some(Ok(rows)) => {
            let text = |row: &Row, i: usize| text_of(row.as_ref(i));
            let warnings: Vec<_> = rows.iter().map(|r| (text(r, 0), text(r, 1), text(r, 2))).collect();
            if !warnings.is_empty() {
                sink(RunEvent::Message { text: warnings_message(&warnings) });
            }
            step
        }
        Some(Err(mysql_async::Error::Server(_))) => step,
        Some(Err(e)) => {
            shared.closed.store(true, Ordering::SeqCst);
            sink(RunEvent::Error { message: format!("{e} The next run reconnects."), code: None, offset: None });
            Step::Failed
        }
    }
}

/// A `SHOW WARNINGS` cell as text; its code arrives as text or as a number.
fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::Bytes(bytes)) => String::from_utf8_lossy(bytes).into_owned(),
        Some(Value::Int(n)) => n.to_string(),
        Some(Value::UInt(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// `SHOW WARNINGS` rows (level, code, message) as one message, a line each.
fn warnings_message(warnings: &[(String, String, String)]) -> String {
    warnings
        .iter()
        .map(|(level, code, message)| format!("{level} {code}: {message}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn rows_affected(n: u64) -> String {
    let noun = if n == 1 { "row" } else { "rows" };
    format!("{n} {noun} affected")
}

fn limit_message(index: usize, limit: usize) -> String {
    format!("Result {} stopped at the {limit}-row limit; only a script's last result can fetch more.", index + 1)
}

/// Reads the transaction flag from the last OK packet. A server error leaves none, and the last
/// known state stays.
fn note_transaction(conn: &Conn, shared: &Shared) {
    if let Some(ok) = conn.last_ok_packet() {
        let open = ok.status_flags().contains(StatusFlags::SERVER_STATUS_IN_TRANS);
        shared.in_transaction.store(open, Ordering::SeqCst);
    }
}

/// Continues the held result with a fresh limit, starting with the row read past the last one,
/// then the rest of its statement.
async fn fetch(conn: &mut Conn, shared: &Shared, cursor: Cursor, limit: usize, mut sink: EventSink) -> Option<Cursor> {
    let started = Instant::now();
    let Cursor { mut current, lookahead, statement, max_rows, next_index } = cursor;
    let mut reader = Reader::new(limit, max_rows, next_index);
    reader.last = true;
    current.taken = 0;
    reader.keep(&mut current, lookahead, &mut sink, shared);
    let step = read_sets(conn, shared, &mut reader, &mut sink, statement, Some(current)).await;
    let step = after_statement(conn, shared, &mut sink, step).await;
    conclude(conn, shared, sink, started, step).await
}

/// Hands the rest of the held result to `rows` whole, and stops at its end without starting a
/// later result of its statement; the next query reads any of those through. The cursor is closed
/// in every case.
async fn drain(conn: &mut Conn, shared: &Shared, cursor: Cursor, mut rows: RowSink, mut sink: EventSink) {
    let started = Instant::now();
    let kept = shared.results().get(cursor.current.index).map_or(0, |k| k.rows.len() as u64);
    // Rows streamed past max_rows were never kept, so kept rows plus the drain would skip them.
    if cursor.current.read > kept {
        sink(RunEvent::Error { message: NOT_KEPT.into(), code: None, offset: None });
        finish(shared, &mut sink, started, false);
        return;
    }
    let mut next_row: Option<Vec<FullCell>> =
        Some(cursor.lookahead.into_iter().map(|(cell, full)| values::whole(cell, full)).collect());
    let mut result = QueryResult::<'_, '_, TextProtocol>::new(&mut *conn);
    let step = loop {
        let row = match next_row.take() {
            Some(row) => row,
            None => {
                if shared.cancelling() {
                    break Step::Cancelled;
                }
                match cancellable(shared, result.next()).await {
                    None => break Step::Killed,
                    Some(Err(e)) => break report(&mut sink, shared, &cursor.statement, e),
                    Some(Ok(None)) => break Step::Ended,
                    Some(Ok(Some(row))) => whole_cells(&row),
                }
            }
        };
        if let Err(message) = rows(row) {
            sink(RunEvent::Error { message, code: None, offset: None });
            break Step::Failed;
        }
    };
    conclude(conn, shared, sink, started, step).await;
}

/// Ends a run, fetch, or drain: unless it failed, was cancelled, or holds a result, reads the rest
/// of the response through and refreshes the session's database (a script can `USE`), then sends
/// `done`. Returns the held result.
async fn conclude(
    conn: &mut Conn,
    shared: &Shared,
    mut sink: EventSink,
    started: Instant,
    step: Step,
) -> Option<Cursor> {
    // A cancel that stopped nothing visible (`KILL QUERY` makes `SLEEP` return early) still ends
    // the run as cancelled.
    let (held, mut cancelled, refresh) = match step {
        Step::Held(cursor) => (Some(cursor), false, false),
        Step::Ended => (None, shared.cancelling(), !shared.cancelling()),
        Step::Failed => (None, false, false),
        Step::Cancelled | Step::Killed => (None, true, false),
    };
    if refresh && !shared.closed.load(Ordering::SeqCst) {
        match refresh_database(conn, shared).await {
            Refreshed::Done => {}
            Refreshed::Killed => cancelled = true,
            Refreshed::Lost(message) => {
                let message = format!("{message} The next run reconnects.");
                sink(RunEvent::Error { message, code: None, offset: None });
            }
        }
    }
    finish(shared, &mut sink, started, cancelled);
    held
}

enum Refreshed {
    Done,
    Killed,
    /// The connection failed (and is marked closed).
    Lost(String),
}

/// Reads any later results of a drained statement through, then the session's database and
/// transaction flag.
async fn refresh_database(conn: &mut Conn, shared: &Shared) -> Refreshed {
    match settle(conn, shared).await {
        Ok(()) => {}
        Err(None) => return Refreshed::Killed,
        Err(Some(message)) => return Refreshed::Lost(message),
    }
    match cancellable(shared, conn.query_first::<Row, _>("SELECT DATABASE()")).await {
        None => Refreshed::Killed,
        Some(Ok(row)) => {
            *shared.database() = database_name(row.as_ref().and_then(|r| r.as_ref(0)));
            note_transaction(conn, shared);
            Refreshed::Done
        }
        Some(Err(mysql_async::Error::Server(_))) => Refreshed::Done,
        Some(Err(e)) => {
            shared.closed.store(true, Ordering::SeqCst);
            Refreshed::Lost(e.to_string())
        }
    }
}

fn finish(shared: &Shared, sink: &mut EventSink, started: Instant, cancelled: bool) {
    shared.busy.store(false, Ordering::SeqCst);
    sink(RunEvent::Done {
        elapsed_ms: started.elapsed().as_millis() as u64,
        in_transaction: shared.in_transaction.load(Ordering::SeqCst),
        cancelled,
    });
}

fn cursor_gone(shared: &Shared, result_index: usize, mut sink: EventSink) {
    sink(RunEvent::Error {
        message: format!("Result {} is no longer open; run the query again.", result_index + 1),
        code: None,
        offset: None,
    });
    finish(shared, &mut sink, Instant::now(), false);
}

/// Streams a statement's error, or turns the one `KILL QUERY` causes into a cancel. A server error
/// keeps the connection and carries its number as the code and, for a syntax error, its place in
/// the script; any other error means the connection is unusable.
fn report(sink: &mut EventSink, shared: &Shared, statement: &Statement, error: mysql_async::Error) -> Step {
    match error {
        mysql_async::Error::Server(e) if e.code == QUERY_INTERRUPTED && shared.cancelling() => Step::Cancelled,
        mysql_async::Error::Server(e) => {
            sink(RunEvent::Error {
                offset: script::error_offset(&statement.text, statement.start, &e.message),
                code: Some(e.code.to_string()),
                message: e.message,
            });
            Step::Failed
        }
        other => {
            shared.closed.store(true, Ordering::SeqCst);
            sink(RunEvent::Error { message: format!("{other} The next run reconnects."), code: None, offset: None });
            Step::Failed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_statement_doubles_backticks() {
        assert_eq!(use_statement("shop"), "USE `shop`");
        assert_eq!(use_statement("we`ird"), "USE `we``ird`");
        assert_eq!(use_statement("a b"), "USE `a b`");
    }

    #[test]
    fn use_target_reads_the_database_a_use_names() {
        assert_eq!(use_target("USE shop"), Some("shop".into()));
        assert_eq!(use_target("  use shop ;\n"), Some("shop".into()));
        assert_eq!(use_target("use `we``ird db`;"), Some("we`ird db".into()));
        assert_eq!(use_target("USE`shop`"), Some("shop".into()));
        assert_eq!(use_target("-- pick\n/* one */ USE shop"), Some("shop".into()));
        assert_eq!(use_target("# note\nUSE shop"), Some("shop".into()));
        assert_eq!(use_target("USE\tshop"), Some("shop".into()));
        for other in ["SELECT 1", "USERS x", "USE", "USE ``", "use `open", "-- USE shop", "/* USE shop */ SELECT 1", ""] {
            assert_eq!(use_target(other), None, "{other}");
        }
    }

    #[test]
    fn database_name_maps_null_to_empty() {
        assert_eq!(database_name(None), "");
        assert_eq!(database_name(Some(&Value::NULL)), "");
        assert_eq!(database_name(Some(&Value::Bytes(b"shop".to_vec()))), "shop");
    }

    #[test]
    fn warnings_message_lists_each_warning() {
        let warnings = vec![
            ("Warning".to_string(), "1265".to_string(), "Data truncated for column 'a' at row 1".to_string()),
            ("Note".to_string(), "1051".to_string(), "Unknown table 'shop.t'".to_string()),
        ];
        assert_eq!(
            warnings_message(&warnings),
            "Warning 1265: Data truncated for column 'a' at row 1\nNote 1051: Unknown table 'shop.t'"
        );
    }

    #[test]
    fn rows_affected_counts() {
        assert_eq!(rows_affected(0), "0 rows affected");
        assert_eq!(rows_affected(1), "1 row affected");
        assert_eq!(rows_affected(3), "3 rows affected");
    }

    #[test]
    fn text_of_reads_text_and_numbers() {
        assert_eq!(text_of(Some(&Value::Bytes(b"Warning".to_vec()))), "Warning");
        assert_eq!(text_of(Some(&Value::UInt(1265))), "1265");
        assert_eq!(text_of(Some(&Value::Int(-1))), "-1");
        assert_eq!(text_of(Some(&Value::NULL)), "");
        assert_eq!(text_of(None), "");
    }
}
