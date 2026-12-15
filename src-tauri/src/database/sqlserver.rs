//! The SQL Server engine (docs/design/database.md section 3.36), on tiberius over a tokio
//! `TcpStream`. Each session owns its client on a dedicated thread running a current-thread
//! runtime and fed by a command queue, as SQLite's does and for the same reason: a result that
//! stopped at the row limit keeps its stream open between `run` and `fetch_more`, and that stream
//! borrows the client. The thread is also the scope of the `tracing` subscriber that recovers
//! `PRINT` messages and row counts (`capture.rs`).
//!
//! Cancel closes the connection: tiberius's attention packet (`cancel_query`) needs the client
//! that a running query's stream borrows, and a stream dropped mid-result leaves the connection
//! unusable. So a cancelled session reports itself
//! closed, `run` and `fetch_more` fail at once, and the commands reconnect on the next run; temp
//! tables, `SET` options, and an open transaction are gone with the old connection. A stream
//! dropped between items is different: the next query reads the rest of its response through
//! first (`flush_stream`), so closing a held cursor that way keeps the connection.

mod batches;
mod capture;
mod connect;
#[cfg(test)]
mod live_tests;
mod schema;
mod values;

use std::collections::HashMap;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::task::Poll;
use std::thread;
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use tiberius::{QueryItem, QueryStream};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_util::compat::Compat;

use super::{
    Cell, CellValue, Column, ConnectionRecord, Credential, EventSink, FullCell, Interrupter,
    ResultSnapshot, RowSink, RunEvent, RunOptions, SchemaNode, Session, SessionInfo,
};
use batches::Batch;
use capture::{Capture, Captured};
use connect::Plan;
pub use connect::is_auth_failure;
use schema::SchemaError;
use values::Full;

type Client = tiberius::Client<Compat<TcpStream>>;

/// An open cursor nobody fetches from is dropped after this long.
const CURSOR_IDLE: Duration = Duration::from_secs(10 * 60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const ROWS_PER_EVENT: usize = 200;
const CLOSED: &str = "The SQL Server connection is closed.";
const NOT_KEPT: &str = "Rows past database.maxRows were not kept; run the query again to save all rows.";

/// Opens a session on `connection`, in `database` when given (else the record's). Blocks while
/// connecting.
pub fn open(
    connection: &ConnectionRecord,
    credential: Option<Credential>,
    database: Option<String>,
) -> Result<Box<dyn Session>, String> {
    let plan = connect::plan(connection, credential.as_ref(), database)?;
    Ok(Box::new(SqlServerSession::start(plan)?))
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
    /// Set by a cancel or close; the thread drops whatever it is waiting on and the connection.
    cancel: AtomicBool,
    wake: Notify,
    /// The connection is gone, so `run` and `fetch_more` fail at once and the commands reopen.
    closed: AtomicBool,
    database: Mutex<String>,
}

impl Shared {
    fn stop(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    fn results(&self) -> MutexGuard<'_, Vec<KeptResult>> {
        self.results.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Cancel(Arc<Shared>);

impl Interrupter for Cancel {
    fn interrupt(&self) {
        if self.0.busy.load(Ordering::SeqCst) {
            self.0.stop();
        }
    }
}

pub struct SqlServerSession {
    tx: UnboundedSender<Command>,
    server_version: String,
    shared: Arc<Shared>,
    interrupter: Arc<Cancel>,
}

impl SqlServerSession {
    fn start(plan: Plan) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            results: Mutex::new(Vec::new()),
            in_transaction: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            wake: Notify::new(),
            closed: AtomicBool::new(false),
            database: Mutex::new(String::new()),
        });
        let (tx, rx) = unbounded_channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<String, String>>();
        let worker_shared = shared.clone();
        thread::Builder::new()
            .name("db-sqlserver".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(runtime) => runtime,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("Could not start the database thread: {e}")));
                        return;
                    }
                };
                let capture = Arc::new(Capture::default());
                let dispatch = capture::dispatch(capture.clone());
                tracing::dispatcher::with_default(&dispatch, || {
                    runtime.block_on(async move {
                        let started = tokio::time::timeout(CONNECT_TIMEOUT, async {
                            let mut client = connect::connect(&plan).await?;
                            let version = startup(&mut client, &worker_shared).await?;
                            Ok::<_, String>((client, version))
                        })
                        .await
                        .unwrap_or_else(|_| {
                            Err(format!(
                                "Timed out connecting to {} after {} seconds.",
                                plan.host,
                                CONNECT_TIMEOUT.as_secs()
                            ))
                        });
                        drop(plan);
                        match started {
                            Ok((client, version)) => {
                                if ready_tx.send(Ok(version)).is_ok() {
                                    worker(client, rx, &worker_shared, &capture).await;
                                }
                            }
                            Err(e) => {
                                let _ = ready_tx.send(Err(e));
                            }
                        }
                    })
                });
            })
            .map_err(|e| format!("Could not start the database thread: {e}"))?;
        let server_version = ready_rx
            .recv()
            .map_err(|_| "The SQL Server connection stopped unexpectedly.".to_string())??;
        let interrupter = Arc::new(Cancel(shared.clone()));
        Ok(SqlServerSession { tx, server_version, shared, interrupter })
    }

    fn send(&self, command: Command) -> Result<(), String> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(CLOSED.into());
        }
        self.tx.send(command).map_err(|_| CLOSED.to_string())
    }
}

/// The server's version and the session's database, read once after the login.
async fn startup(client: &mut Client, shared: &Shared) -> Result<String, String> {
    let sql = "SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(128)), \
               CAST(SERVERPROPERTY('Edition') AS nvarchar(128)), DB_NAME()";
    let row = async { client.simple_query(sql).await?.into_row().await }
        .await
        .map_err(|e| format!("Could not read the server version: {e}"))?;
    let text = |i: usize| row.as_ref().and_then(|r| r.get::<&str, _>(i)).unwrap_or_default().to_string();
    *shared.database.lock().unwrap_or_else(|e| e.into_inner()) = text(2);
    let product = if text(1).starts_with("SQL Azure") { "Azure SQL" } else { "SQL Server" };
    Ok(format!("{product} {}", text(0)))
}

impl Session for SqlServerSession {
    fn info(&self) -> SessionInfo {
        SessionInfo {
            server_version: self.server_version.clone(),
            database: self.shared.database.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            // `readOnly` on SQL Server means confirmations in the pane; nothing stops a write.
            read_only_enforced: false,
            in_transaction: self.in_transaction(),
            databases: true,
        }
    }

    fn run(&self, script: String, options: RunOptions, sink: EventSink) -> Result<(), String> {
        self.shared.busy.store(true, Ordering::SeqCst);
        self.send(Command::Run { script, options, sink })
            .inspect_err(|_| self.shared.busy.store(false, Ordering::SeqCst))
    }

    fn fetch_more(&self, result_index: usize, limit: usize, sink: EventSink) -> Result<(), String> {
        self.shared.busy.store(true, Ordering::SeqCst);
        self.send(Command::FetchMore { result_index, limit, sink })
            .inspect_err(|_| self.shared.busy.store(false, Ordering::SeqCst))
    }

    fn drain(&self, result_index: usize, rows: RowSink, sink: EventSink) -> Result<(), String> {
        self.shared.busy.store(true, Ordering::SeqCst);
        self.send(Command::Drain { result_index, rows, sink })
            .inspect_err(|_| self.shared.busy.store(false, Ordering::SeqCst))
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
        self.send(Command::Schema { path: path.to_vec(), reply })?;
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
                    .map(|(c, cell)| match (cell, kept.full.get(&(r, c))) {
                        (_, Some(Full::Text(text))) => FullCell::Text(text.clone()),
                        (_, Some(Full::Binary(bytes))) => FullCell::Binary(bytes.clone()),
                        (Cell::Null, None) => FullCell::Null,
                        (Cell::Bool(b), None) => FullCell::Bool(*b),
                        (Cell::Number(n), None) => FullCell::Number(*n),
                        (Cell::Text(text), None) => FullCell::Text(text.clone()),
                        (Cell::Cut(cut), None) => FullCell::Binary(values::unhex(&cut.cut)),
                    })
                    .collect()
            })
            .collect();
        Some(ResultSnapshot { columns: kept.columns.clone(), rows })
    }

    fn switch_database(&self, name: &str) -> Result<(), String> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::Use { name: name.to_string(), reply })?;
        answer.recv().map_err(|_| CLOSED.to_string())?
    }

    fn close(&self) {
        self.shared.stop();
        let _ = self.tx.send(Command::Close);
    }
}

impl Drop for SqlServerSession {
    fn drop(&mut self) {
        self.close();
    }
}

async fn worker(mut client: Client, mut rx: UnboundedReceiver<Command>, shared: &Shared, capture: &Capture) {
    let mut queued: Option<Command> = None;
    loop {
        if shared.cancel.load(Ordering::SeqCst) {
            break;
        }
        let command = match queued.take() {
            Some(command) => command,
            None => match rx.recv().await {
                Some(command) => command,
                None => break,
            },
        };
        match command {
            Command::Close => break,
            Command::Run { script, options, sink } => {
                queued = run_script(&mut client, &mut rx, shared, capture, script, options, sink).await;
            }
            Command::FetchMore { result_index, sink, .. } | Command::Drain { result_index, sink, .. } => {
                cursor_gone(shared, result_index, sink)
            }
            Command::Schema { path, reply } => {
                let current = shared.database.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let nodes = match schema::children(&mut client, &current, &path).await {
                    Ok(nodes) => Ok(nodes),
                    Err(SchemaError::Missing) => Err("That schema item does not exist.".into()),
                    Err(SchemaError::Connection(e)) => {
                        shared.closed.store(true, Ordering::SeqCst);
                        Err(e.to_string())
                    }
                };
                let _ = reply.send(nodes);
            }
            Command::Use { name, reply } => {
                let _ = reply.send(use_database(&mut client, shared, &name).await);
            }
        }
        if shared.closed.load(Ordering::SeqCst) {
            break;
        }
    }
    // Commands that slipped in after the connection went still get an answer, so no run waits
    // forever for its `done`.
    shared.closed.store(true, Ordering::SeqCst);
    rx.close();
    while let Ok(command) = rx.try_recv() {
        match command {
            Command::Run { mut sink, .. } | Command::FetchMore { mut sink, .. } | Command::Drain { mut sink, .. } => {
                sink(RunEvent::Error { message: format!("{CLOSED} The next run reconnects."), code: None, offset: None });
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
}

async fn use_database(client: &mut Client, shared: &Shared, name: &str) -> Result<(), String> {
    let sql = format!("USE {}; SELECT DB_NAME()", schema::bracket(name));
    match async { client.simple_query(sql).await?.into_row().await }.await {
        Ok(row) => {
            let current = row.as_ref().and_then(|r| r.get::<&str, _>(0)).unwrap_or(name).to_string();
            *shared.database.lock().unwrap_or_else(|e| e.into_inner()) = current;
            Ok(())
        }
        Err(tiberius::error::Error::Server(e)) => Err(e.message().to_string()),
        Err(e) => {
            shared.closed.store(true, Ordering::SeqCst);
            Err(e.to_string())
        }
    }
}

/// Awaits `future` unless the session is cancelled or closed first, in which case it is dropped
/// and the answer is None.
async fn cancellable<F: Future>(shared: &Shared, future: F) -> Option<F::Output> {
    let mut future = pin!(future);
    let mut woken = pin!(shared.wake.notified());
    poll_fn(|cx| {
        // Polling `woken` registers this task for the cancel's wake-up; the flag is set before
        // the notify, so checking it after catches a cancel that came first.
        if woken.as_mut().poll(cx).is_ready() || shared.cancel.load(Ordering::SeqCst) {
            return Poll::Ready(None);
        }
        future.as_mut().poll(cx).map(Some)
    })
    .await
}

/// How reading a stream stopped.
enum Step {
    /// The batch's response is fully read.
    Ended,
    /// A result reached the limit with rows left, in the script's last batch, so its stream stays
    /// open for Fetch more.
    Held,
    Failed(tiberius::error::Error),
    Cancelled,
}

/// How a run ended, for its `done`.
enum Outcome {
    Finished,
    Cancelled,
}

/// The result being read: its index, every row read from it so far, and rows taken toward the
/// current run's or fetch's limit.
struct Current {
    index: usize,
    read: u64,
    taken: usize,
}

/// Reads a run's results into events, across its batches and any fetches.
struct Reader {
    limit: usize,
    max_rows: usize,
    next_index: usize,
    current: Option<Current>,
    /// Reading past the end of a result that hit the limit but cannot stay open.
    skipping: bool,
    pending: Vec<Vec<Cell>>,
    /// Only a result in the script's last batch (and its last repeat) can keep its stream open;
    /// any other must be read through so the next batch can run on the connection.
    last_batch: bool,
    /// The row read past the limit, which shows that rows remain; the next fetch starts with it.
    lookahead: Option<Vec<(Cell, Option<Full>)>>,
}

impl Reader {
    fn new(options: RunOptions) -> Self {
        Reader {
            limit: options.limit.max(1),
            max_rows: options.max_rows,
            next_index: 0,
            current: None,
            skipping: false,
            pending: Vec::new(),
            last_batch: false,
            lookahead: None,
        }
    }

    fn start(&mut self, columns: &[tiberius::Column], sink: &mut EventSink, shared: &Shared) {
        self.end(sink, false);
        let index = self.next_index;
        self.next_index += 1;
        let columns: Vec<Column> = columns
            .iter()
            .map(|c| Column {
                name: c.name().to_string(),
                type_name: values::type_name(c.column_type()).to_string(),
                nullable: None,
                json: false,
            })
            .collect();
        sink(RunEvent::ResultStart { result_index: index, columns: columns.clone() });
        shared.results().push(KeptResult { columns, rows: Vec::new(), full: HashMap::new() });
        self.current = Some(Current { index, read: 0, taken: 0 });
        self.skipping = false;
    }

    fn flush(&mut self, sink: &mut EventSink) {
        if let (Some(current), false) = (&self.current, self.pending.is_empty()) {
            sink(RunEvent::Rows { result_index: current.index, rows: std::mem::take(&mut self.pending) });
        }
    }

    fn end(&mut self, sink: &mut EventSink, more: bool) {
        self.flush(sink);
        if let Some(current) = self.current.take() {
            sink(RunEvent::ResultEnd { result_index: current.index, row_count: current.read, more });
        }
        self.lookahead = None;
    }

    fn keep(&mut self, row: Vec<(Cell, Option<Full>)>, sink: &mut EventSink, shared: &Shared) {
        let Some(current) = self.current.as_mut() else { return };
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
        let index = current.index;
        self.pending.push(cells);
        if self.pending.len() == ROWS_PER_EVENT {
            sink(RunEvent::Rows { result_index: index, rows: std::mem::take(&mut self.pending) });
        }
    }

    /// Starts a fetch on the held result: a fresh limit, beginning with the row read past the
    /// last one.
    fn resume(&mut self, limit: usize, sink: &mut EventSink, shared: &Shared) {
        self.limit = limit.max(1);
        if let Some(current) = self.current.as_mut() {
            current.taken = 0;
        }
        if let Some(row) = self.lookahead.take() {
            self.keep(row, sink, shared);
        }
    }

    /// Turns what the capture saw since the last item into events, in the order the server sent
    /// it. A DONE token ends the result it follows; one after a statement without a result set
    /// reports its row count.
    fn drain(&mut self, sink: &mut EventSink, shared: &Shared, capture: &Capture) {
        for event in capture.take() {
            match event {
                Captured::Message(text) => {
                    self.flush(sink);
                    sink(RunEvent::Message { text });
                }
                Captured::Done { count } => {
                    if self.current.is_some() {
                        self.end(sink, false);
                    } else if self.skipping {
                        self.skipping = false;
                    } else if let Some(n) = count {
                        let noun = if n == 1 { "row" } else { "rows" };
                        sink(RunEvent::Message { text: format!("{n} {noun} affected") });
                    }
                }
                Captured::Transaction(open) => shared.in_transaction.store(open, Ordering::SeqCst),
                Captured::Database(name) => *shared.database.lock().unwrap_or_else(|e| e.into_inner()) = name,
            }
        }
    }
}

/// Reads a batch's response until it ends, fails, is cancelled, or a result is held at the
/// limit.
async fn pump(
    stream: &mut QueryStream<'_>,
    reader: &mut Reader,
    sink: &mut EventSink,
    shared: &Shared,
    capture: &Capture,
) -> Step {
    loop {
        let next = cancellable(shared, stream.try_next()).await;
        reader.drain(sink, shared, capture);
        let item = match next {
            None => return Step::Cancelled,
            Some(Err(e)) => {
                reader.end(sink, false);
                return Step::Failed(e);
            }
            Some(Ok(None)) => {
                reader.end(sink, false);
                return Step::Ended;
            }
            Some(Ok(Some(item))) => item,
        };
        let row = match item {
            QueryItem::Metadata(meta) => {
                reader.start(meta.columns(), sink, shared);
                continue;
            }
            QueryItem::Row(row) => row,
        };
        let Some(current) = reader.current.as_ref().filter(|_| !reader.skipping) else { continue };
        let cells: Vec<(Cell, Option<Full>)> =
            row.cells().map(|(column, data)| values::convert(column.column_type(), data)).collect();
        if current.taken < reader.limit {
            reader.keep(cells, sink, shared);
            continue;
        }
        let (index, read) = (current.index, current.read);
        reader.flush(sink);
        if reader.last_batch {
            reader.lookahead = Some(cells);
            sink(RunEvent::ResultEnd { result_index: index, row_count: read, more: true });
            return Step::Held;
        }
        reader.end(sink, false);
        sink(RunEvent::Message {
            text: format!(
                "Result {} stopped at the {}-row limit; only a script's last result can fetch more.",
                index + 1,
                reader.limit
            ),
        });
        reader.skipping = true;
    }
}

async fn run_script(
    client: &mut Client,
    rx: &mut UnboundedReceiver<Command>,
    shared: &Shared,
    capture: &Capture,
    script: String,
    options: RunOptions,
    mut sink: EventSink,
) -> Option<Command> {
    let started = Instant::now();
    shared.results().clear();
    let batches = batches::go_batches(&script);
    let mut reader = Reader::new(options);
    let last = batches.len().saturating_sub(1);
    let outcome = 'run: {
        for (b, batch) in batches.iter().enumerate() {
            for round in 0..batch.count {
                reader.last_batch = b == last && round + 1 == batch.count;
                capture.take();
                capture.arm(true);
                let mut stream = match cancellable(shared, client.simple_query(batch.text)).await {
                    None => break 'run Outcome::Cancelled,
                    Some(Err(e)) => {
                        capture.arm(false);
                        reader.drain(&mut sink, shared, capture);
                        report(&mut sink, shared, &script, batch, &e);
                        break 'run Outcome::Finished;
                    }
                    Some(Ok(stream)) => stream,
                };
                let step = pump(&mut stream, &mut reader, &mut sink, shared, capture).await;
                capture.arm(false);
                match step {
                    Step::Ended => {}
                    Step::Cancelled => break 'run Outcome::Cancelled,
                    Step::Failed(e) => {
                        report(&mut sink, shared, &script, batch, &e);
                        break 'run Outcome::Finished;
                    }
                    Step::Held => {
                        finish(shared, &mut sink, started, false);
                        drop(sink);
                        return match hold(&mut stream, &mut reader, rx, shared, capture).await {
                            Held::Next(command) => command,
                            Held::Fetched { mut sink, started, step } => {
                                drop(stream);
                                let outcome = match step {
                                    Step::Cancelled => Outcome::Cancelled,
                                    Step::Failed(e) => {
                                        report(&mut sink, shared, &script, batch, &e);
                                        Outcome::Finished
                                    }
                                    Step::Ended | Step::Held => Outcome::Finished,
                                };
                                conclude(client, shared, sink, started, outcome).await
                            }
                        };
                    }
                }
            }
        }
        Outcome::Finished
    };
    capture.arm(false);
    conclude(client, shared, sink, started, outcome).await
}

/// How holding a result open ended.
enum Held {
    /// Another command arrived (handled next, after the stream is dropped), or the cursor sat
    /// idle too long or a drain stopped without reading it to its end (None).
    Next(Option<Command>),
    /// A fetch read the response to its end, failed, or was cancelled; its `done` is still due.
    Fetched { sink: EventSink, started: Instant, step: Step },
}

/// Keeps a result's stream open for Fetch more until another command arrives, the response
/// ends, a drain closes it, or it sits idle for `CURSOR_IDLE`. A fetch that reaches a later result of the same batch
/// streams it as a new result, under its own limit. Abandoning the stream leaves the rest of the
/// response unread; tiberius reads it through before the next query, so statements after the held
/// result still run on the server, unseen.
async fn hold(
    stream: &mut QueryStream<'_>,
    reader: &mut Reader,
    rx: &mut UnboundedReceiver<Command>,
    shared: &Shared,
    capture: &Capture,
) -> Held {
    loop {
        let command = match tokio::time::timeout(CURSOR_IDLE, rx.recv()).await {
            Err(_) => return Held::Next(None),
            Ok(None) => return Held::Next(Some(Command::Close)),
            Ok(Some(command)) => command,
        };
        let (result_index, limit, mut sink) = match command {
            Command::FetchMore { result_index, limit, sink } => (result_index, limit, sink),
            Command::Drain { result_index, rows, sink } => {
                if let Some(held) = drain_held(stream, reader, shared, capture, result_index, rows, sink).await {
                    return held;
                }
                continue;
            }
            command => return Held::Next(Some(command)),
        };
        if reader.current.as_ref().map(|c| c.index) != Some(result_index) {
            cursor_gone(shared, result_index, sink);
            continue;
        }
        let started = Instant::now();
        capture.take();
        capture.arm(true);
        reader.resume(limit, &mut sink, shared);
        let step = pump(stream, reader, &mut sink, shared, capture).await;
        capture.arm(false);
        match step {
            Step::Held => finish(shared, &mut sink, started, false),
            step => return Held::Fetched { sink, started, step },
        }
    }
}

/// Hands the rest of the held result to `rows` whole, and stops at its end without starting a
/// later result of the batch. None when `result_index` is not the held result, so the cursor stays
/// open. The refusal and a `rows` error drop the stream between items, leaving the rest of the
/// response for the next query to read through; the connection and any transaction stay.
async fn drain_held(
    stream: &mut QueryStream<'_>,
    reader: &mut Reader,
    shared: &Shared,
    capture: &Capture,
    result_index: usize,
    mut rows: RowSink,
    mut sink: EventSink,
) -> Option<Held> {
    let Some(current) = reader.current.as_ref().filter(|c| c.index == result_index) else {
        cursor_gone(shared, result_index, sink);
        return None;
    };
    let started = Instant::now();
    let kept = shared.results().get(result_index).map_or(0, |k| k.rows.len() as u64);
    // Rows streamed past max_rows were never kept, so kept rows plus the drain would skip them.
    if current.read > kept {
        sink(RunEvent::Error { message: NOT_KEPT.into(), code: None, offset: None });
        finish(shared, &mut sink, started, false);
        return Some(Held::Next(None));
    }
    capture.take();
    capture.arm(true);
    // The row read past the limit while holding comes first.
    let mut next_row: Option<Vec<FullCell>> =
        reader.lookahead.take().map(|row| row.into_iter().map(|(cell, full)| values::whole(cell, full)).collect());
    let step = loop {
        let row = match next_row.take() {
            Some(row) => row,
            None => {
                let next = cancellable(shared, stream.try_next()).await;
                relay_drain_capture(&mut sink, shared, capture);
                match next {
                    None => break Step::Cancelled,
                    Some(Err(e)) => break Step::Failed(e),
                    // A later result's metadata ends this one; the rest is read through by
                    // `conclude`'s next query.
                    Some(Ok(None | Some(QueryItem::Metadata(_)))) => break Step::Ended,
                    Some(Ok(Some(QueryItem::Row(row)))) => row
                        .cells()
                        .map(|(column, data)| values::convert_whole(column.column_type(), data))
                        .collect(),
                }
            }
        };
        if let Err(message) = rows(row) {
            capture.arm(false);
            sink(RunEvent::Error { message, code: None, offset: None });
            finish(shared, &mut sink, started, false);
            return Some(Held::Next(None));
        }
    };
    capture.arm(false);
    Some(Held::Fetched { sink, started, step })
}

/// Passes on what the capture saw during a drain: messages and transaction and database changes,
/// but not row counts, since the drained result reports none.
fn relay_drain_capture(sink: &mut EventSink, shared: &Shared, capture: &Capture) {
    for event in capture.take() {
        match event {
            Captured::Message(text) => sink(RunEvent::Message { text }),
            Captured::Done { .. } => {}
            Captured::Transaction(open) => shared.in_transaction.store(open, Ordering::SeqCst),
            Captured::Database(name) => *shared.database.lock().unwrap_or_else(|e| e.into_inner()) = name,
        }
    }
}

/// Ends a run or fetch whose stream is done: reads `@@TRANCOUNT` while the connection is free,
/// then sends `done`. Returns `Close` when the connection is gone, so the thread stops.
async fn conclude(
    client: &mut Client,
    shared: &Shared,
    mut sink: EventSink,
    started: Instant,
    outcome: Outcome,
) -> Option<Command> {
    let mut cancelled = matches!(outcome, Outcome::Cancelled);
    if !cancelled && !shared.closed.load(Ordering::SeqCst) {
        let count = async { client.simple_query("SELECT @@TRANCOUNT").await?.into_row().await };
        match cancellable(shared, count).await {
            None => cancelled = true,
            Some(Ok(row)) => {
                let open = row.and_then(|r| r.get::<i32, _>(0)).unwrap_or(0) > 0;
                shared.in_transaction.store(open, Ordering::SeqCst);
            }
            Some(Err(tiberius::error::Error::Server(_))) => {}
            Some(Err(_)) => shared.closed.store(true, Ordering::SeqCst),
        }
    }
    if cancelled {
        // Set before `done`, so the run the page sends next already fails and reconnects. The
        // closed connection took any open transaction with it, and the cancel message already
        // says so, so the next run reconnects rather than reporting the loss a second time.
        shared.closed.store(true, Ordering::SeqCst);
        shared.in_transaction.store(false, Ordering::SeqCst);
    }
    finish(shared, &mut sink, started, cancelled);
    shared.closed.load(Ordering::SeqCst).then_some(Command::Close)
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

/// Streams a run's error. A server error keeps the connection and carries its number as the
/// code and, unless it was raised inside a procedure, the position of its line; any other error
/// means the connection is unusable.
fn report(sink: &mut EventSink, shared: &Shared, script: &str, batch: &Batch<'_>, error: &tiberius::error::Error) {
    let event = match error {
        tiberius::error::Error::Server(e) => RunEvent::Error {
            message: e.message().to_string(),
            code: Some(e.code().to_string()),
            offset: if e.procedure().is_empty() { batches::line_offset(script, batch, e.line()) } else { None },
        },
        other => {
            shared.closed.store(true, Ordering::SeqCst);
            RunEvent::Error { message: format!("{other} The next run reconnects."), code: None, offset: None }
        }
    };
    sink(event);
}
