//! The PostgreSQL engine (docs/design/database.md section 3.36), on `tokio-postgres` with TLS
//! through `tokio-postgres-rustls`. A session is a worker task on the app's async runtime that owns
//! the client and takes commands from a queue, beside a task that drives the connection and
//! forwards the server's notices.
//!
//! The script is split into statements here and each runs through the extended protocol, not
//! the whole script through the simple protocol: the simple protocol returns every value as
//! untyped text and cannot stop a result partway. A statement with result columns is bound to a
//! portal inside a transaction (the user's own, or a `BEGIN` the engine adds and commits) and read
//! with `Execute` row counts, so the row limit stops the server rather than discarding rows, and
//! the portal stays suspended for Fetch more with the SQL never rewritten.

mod schema;
mod script;
mod values;

use std::collections::{HashMap, VecDeque};
use std::future::poll_fn;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio_postgres::config::SslMode;
use tokio_postgres::error::{DbError, ErrorPosition, SqlState};
use tokio_postgres::{
    AsyncMessage, CancelToken, Client, Config, Connection, NoTls, Portal, Statement, Transaction,
};
use tokio_postgres_rustls::MakeRustlsConnect;

use super::{
    tls, Cell, CellValue, Column, ConnectionRecord, Credential, EventSink, FullCell, Interrupter,
    ResultSnapshot, RowSink, RunEvent, RunOptions, SchemaNode, Session, SessionInfo, TlsMode,
};
use values::{hex, unhex, Full};

/// An open cursor nobody fetches from is closed after this long, ending its transaction.
const CURSOR_IDLE: Duration = Duration::from_secs(10 * 60);
/// How long a cancel request gets before the connection is closed instead.
const CANCEL_GRACE: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const ROWS_PER_EVENT: usize = 200;
const DRAIN_BATCH: i32 = 1000;
const DEFAULT_PORT: u16 = 5432;

enum Command {
    Run {
        script: String,
        options: RunOptions,
        sink: EventSink,
    },
    FetchMore {
        result_index: usize,
        limit: usize,
        sink: EventSink,
    },
    Drain {
        result_index: usize,
        rows: RowSink,
        sink: EventSink,
    },
    Schema {
        path: Vec<String>,
        reply: std_mpsc::Sender<Result<Vec<SchemaNode>, String>>,
    },
    Close,
}

struct KeptResult {
    columns: Vec<Column>,
    rows: Vec<Vec<Cell>>,
    full: HashMap<(usize, usize), Full>,
}

/// State the worker writes and the session's callers read without queueing behind a run.
struct Shared {
    results: Mutex<Vec<KeptResult>>,
    in_transaction: AtomicBool,
    /// Set from a run's or fetch's submission until its `done`, so a late cancel does not land on
    /// the next run.
    busy: AtomicBool,
    /// Counts submissions, so a cancel's delayed close applies only to the run it was for.
    generation: AtomicU64,
    cancel_requested: AtomicBool,
    /// Set once the connection is gone, so `run` and `fetch_more` fail at once and the commands
    /// reconnect.
    closed: AtomicBool,
    driver: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
}

impl Shared {
    fn kill_connection(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(driver) = self
            .driver
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            driver.abort();
        }
    }
}

#[derive(Clone)]
enum CancelTls {
    Plain,
    Rustls(MakeRustlsConnect),
}

struct PostgresInterrupter {
    shared: Arc<Shared>,
    token: CancelToken,
    tls: CancelTls,
}

impl Interrupter for PostgresInterrupter {
    fn interrupt(&self) {
        if !self.shared.busy.load(Ordering::SeqCst) {
            return;
        }
        self.shared.cancel_requested.store(true, Ordering::SeqCst);
        let generation = self.shared.generation.load(Ordering::SeqCst);
        let (shared, token, tls) = (self.shared.clone(), self.token.clone(), self.tls.clone());
        tauri::async_runtime::spawn(async move {
            let _ = match tls {
                CancelTls::Plain => token.cancel_query(NoTls).await,
                CancelTls::Rustls(tls) => token.cancel_query(tls).await,
            };
            tokio::time::sleep(CANCEL_GRACE).await;
            // A server too busy to act on the cancel (or a proxy that drops it) still frees the
            // pane: closing the socket ends the run, and the next run reconnects.
            if shared.busy.load(Ordering::SeqCst)
                && shared.generation.load(Ordering::SeqCst) == generation
            {
                shared.kill_connection();
            }
        });
    }
}

pub struct PostgresSession {
    tx: UnboundedSender<Command>,
    info: SessionInfo,
    shared: Arc<Shared>,
    interrupter: Arc<PostgresInterrupter>,
}

/// Opens a session on `connection`, in `database` when given (else the record's).
pub fn open(
    connection: &ConnectionRecord,
    credential: Option<Credential>,
    database: Option<String>,
) -> Result<Box<dyn Session>, String> {
    let connection = connection.clone();
    let (reply, answer) = std_mpsc::channel();
    // Run on the runtime and wait here, so this works from any blocking thread.
    tauri::async_runtime::spawn(async move {
        let _ = reply.send(connect(connection, credential, database).await);
    });
    let session = answer
        .recv()
        .map_err(|_| "The connection attempt stopped unexpectedly.".to_string())??;
    Ok(Box::new(session))
}

async fn connect(
    record: ConnectionRecord,
    credential: Option<Credential>,
    database: Option<String>,
) -> Result<PostgresSession, String> {
    let host = record
        .host
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();
    let port = record.port.unwrap_or(DEFAULT_PORT);
    let user = non_blank(record.user.as_deref())
        .unwrap_or("postgres")
        .to_string();
    // Postgres itself defaults the database to the user name.
    let dbname = database
        .as_deref()
        .and_then(|d| non_blank(Some(d)))
        .or_else(|| non_blank(record.database.as_deref()))
        .unwrap_or(&user)
        .to_string();
    let setup = tls::setup(record.tls.as_ref(), &host)?;

    let mut config = Config::new();
    config
        .host(&host)
        .port(port)
        .user(&user)
        .dbname(&dbname)
        .application_name("Bashboard")
        .connect_timeout(CONNECT_TIMEOUT)
        .ssl_mode(match setup.mode {
            TlsMode::Disable => SslMode::Disable,
            // tokio-postgres's Prefer already falls back to plain when the server refuses TLS.
            TlsMode::Prefer => SslMode::Prefer,
            TlsMode::Require | TlsMode::Verify => SslMode::Require,
        });
    // A token command's output arrives as a password; tokens are passwords to Postgres (Entra, RDS IAM).
    if let Some(Credential::Password(secret) | Credential::AccessToken(secret)) = &credential {
        config.password(secret.expose());
    }

    let shared = Arc::new(Shared {
        results: Mutex::new(Vec::new()),
        in_transaction: AtomicBool::new(false),
        busy: AtomicBool::new(false),
        generation: AtomicU64::new(0),
        cancel_requested: AtomicBool::new(false),
        closed: AtomicBool::new(false),
        driver: Mutex::new(None),
    });
    let (notice_tx, notices) = mpsc::unbounded_channel();
    let where_ = format!("{host}:{port}");
    let (client, cancel_tls, driver) = match setup.config {
        None => {
            let (client, conn) = config
                .connect(NoTls)
                .await
                .map_err(|e| connect_error(&where_, &e))?;
            (
                client,
                CancelTls::Plain,
                tauri::async_runtime::spawn(drive(conn, notice_tx, shared.clone())),
            )
        }
        Some(tls_config) => {
            let tls = MakeRustlsConnect::new((*tls_config).clone());
            let (client, conn) = config
                .connect(tls.clone())
                .await
                .map_err(|e| connect_error(&where_, &e))?;
            (
                client,
                CancelTls::Rustls(tls),
                tauri::async_runtime::spawn(drive(conn, notice_tx, shared.clone())),
            )
        }
    };
    *shared.driver.lock().unwrap_or_else(|e| e.into_inner()) = Some(driver);

    let prepared = async {
        if record.read_only {
            client
                .batch_execute("SET default_transaction_read_only = on")
                .await?;
        }
        client
            .query_one(
                "SELECT current_setting('server_version'), current_database()::text",
                &[],
            )
            .await
    };
    let row = match prepared.await {
        Ok(row) => row,
        Err(e) => {
            shared.kill_connection();
            return Err(connect_error(&where_, &e));
        }
    };
    let version: String = row.try_get(0).unwrap_or_default();
    let current: String = row.try_get(1).unwrap_or(dbname);

    let interrupter = Arc::new(PostgresInterrupter {
        shared: shared.clone(),
        token: client.cancel_token(),
        tls: cancel_tls,
    });
    let (tx, rx) = mpsc::unbounded_channel();
    let ctx = Ctx {
        notices,
        queued: VecDeque::new(),
        shared: shared.clone(),
        database: current.clone(),
    };
    tauri::async_runtime::spawn(worker(client, rx, ctx));
    Ok(PostgresSession {
        tx,
        info: SessionInfo {
            server_version: format!("PostgreSQL {version}"),
            database: current,
            // A query can turn default_transaction_read_only off again, so the pane does not
            // show the lock.
            read_only_enforced: false,
            in_transaction: false,
            databases: true,
        },
        shared,
        interrupter,
    })
}

fn non_blank(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// A connect error with its SQLSTATE in parentheses, so the commands can tell an authentication
/// failure (`28P01`, `28000`) from the rest.
fn connect_error(where_: &str, error: &tokio_postgres::Error) -> String {
    match error.as_db_error() {
        Some(db) => format!(
            "Could not connect to {where_}: {} ({})",
            db.message(),
            db.code().code()
        ),
        None => format!("Could not connect to {where_}: {error}"),
    }
}

/// Drives the connection, forwarding notices. A notice is forwarded before the reply that
/// follows it on the wire reaches the worker, so draining the notice queue before each event keeps
/// them in order.
async fn drive<S, T>(
    mut conn: Connection<S, T>,
    notices: UnboundedSender<DbError>,
    shared: Arc<Shared>,
) where
    S: AsyncRead + AsyncWrite + Unpin,
    T: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        match poll_fn(|cx| conn.poll_message(cx)).await {
            Some(Ok(AsyncMessage::Notice(notice))) => {
                let _ = notices.send(notice);
            }
            Some(Ok(_)) => {}
            Some(Err(_)) | None => break,
        }
    }
    shared.closed.store(true, Ordering::SeqCst);
}

impl PostgresSession {
    fn submit(&self, command: Command) -> Result<(), String> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err("The connection to the server was lost.".into());
        }
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.cancel_requested.store(false, Ordering::SeqCst);
        self.shared.busy.store(true, Ordering::SeqCst);
        self.tx.send(command).map_err(|_| {
            self.shared.busy.store(false, Ordering::SeqCst);
            "The database session is closed.".to_string()
        })
    }
}

impl Session for PostgresSession {
    fn info(&self) -> SessionInfo {
        SessionInfo {
            in_transaction: self.in_transaction(),
            ..self.info.clone()
        }
    }

    fn run(&self, script: String, options: RunOptions, sink: EventSink) -> Result<(), String> {
        self.submit(Command::Run {
            script,
            options,
            sink,
        })
    }

    fn fetch_more(&self, result_index: usize, limit: usize, sink: EventSink) -> Result<(), String> {
        self.submit(Command::FetchMore {
            result_index,
            limit,
            sink,
        })
    }

    fn drain(&self, result_index: usize, rows: RowSink, sink: EventSink) -> Result<(), String> {
        self.submit(Command::Drain {
            result_index,
            rows,
            sink,
        })
    }

    fn in_transaction(&self) -> bool {
        self.shared.in_transaction.load(Ordering::SeqCst)
    }

    fn interrupter(&self) -> Arc<dyn Interrupter> {
        self.interrupter.clone()
    }

    fn cell_value(&self, result_index: usize, row: usize, col: usize) -> Option<CellValue> {
        let results = lock_results(&self.shared);
        let kept = results.get(result_index)?;
        if let Some(full) = kept.full.get(&(row, col)) {
            return Some(match full {
                Full::Text(text) => CellValue {
                    text: Some(text.clone()),
                    binary: false,
                },
                Full::Binary(bytes) => CellValue {
                    text: Some(hex(bytes)),
                    binary: true,
                },
            });
        }
        Some(match kept.rows.get(row)?.get(col)? {
            Cell::Null => CellValue {
                text: None,
                binary: false,
            },
            Cell::Bool(b) => CellValue {
                text: Some(b.to_string()),
                binary: false,
            },
            Cell::Number(n) => CellValue {
                text: Some(n.to_string()),
                binary: false,
            },
            Cell::Text(text) => CellValue {
                text: Some(text.clone()),
                binary: false,
            },
            // A cut cell with no kept full value is a bytea short enough that its hex is whole.
            Cell::Cut(cut) => CellValue {
                text: Some(cut.cut.clone()),
                binary: cut.binary,
            },
        })
    }

    fn schema(&self, path: &[String]) -> Result<Vec<SchemaNode>, String> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err("The connection to the server was lost.".into());
        }
        let (reply, answer) = std_mpsc::channel();
        self.tx
            .send(Command::Schema {
                path: path.to_vec(),
                reply,
            })
            .map_err(|_| "The database session is closed.".to_string())?;
        answer
            .recv()
            .map_err(|_| "The database session is closed.".to_string())?
    }

    fn result_snapshot(&self, result_index: usize) -> Option<ResultSnapshot> {
        let results = lock_results(&self.shared);
        let kept = results.get(result_index)?;
        let rows = kept
            .rows
            .iter()
            .enumerate()
            .map(|(r, row)| {
                row.iter()
                    .enumerate()
                    .map(|(c, cell)| whole(cell, kept.full.get(&(r, c))))
                    .collect()
            })
            .collect();
        Some(ResultSnapshot {
            columns: kept.columns.clone(),
            rows,
        })
    }

    fn switch_database(&self, _name: &str) -> Result<(), String> {
        Err("A PostgreSQL connection serves one database; reconnect to use another.".into())
    }

    fn close(&self) {
        let _ = self.tx.send(Command::Close);
        self.shared.kill_connection();
    }
}

impl Drop for PostgresSession {
    fn drop(&mut self) {
        self.close();
    }
}

/// A converted cell made whole again from its kept full value, if it has one.
fn whole(cell: &Cell, full: Option<&Full>) -> FullCell {
    match (cell, full) {
        (_, Some(Full::Text(text))) => FullCell::Text(text.clone()),
        (_, Some(Full::Binary(bytes))) => FullCell::Binary(bytes.clone()),
        (Cell::Null, None) => FullCell::Null,
        (Cell::Bool(b), None) => FullCell::Bool(*b),
        (Cell::Number(n), None) => FullCell::Number(*n),
        (Cell::Text(text), None) => FullCell::Text(text.clone()),
        // A cut cell with no kept full value is a bytea short enough that its hex is whole.
        (Cell::Cut(cut), None) => FullCell::Binary(unhex(&cut.cut)),
    }
}

fn lock_results(shared: &Shared) -> std::sync::MutexGuard<'_, Vec<KeptResult>> {
    shared.results.lock().unwrap_or_else(|e| e.into_inner())
}

/// The worker's state besides the client, which a transaction borrows.
struct Ctx {
    notices: UnboundedReceiver<DbError>,
    /// Notices taken off the queue early (to drop one) and not yet sent.
    queued: VecDeque<DbError>,
    shared: Arc<Shared>,
    database: String,
}

impl Ctx {
    /// Sends an event after any notices the server sent before it.
    fn emit(&mut self, sink: &mut EventSink, event: RunEvent) {
        self.flush_notices(sink);
        sink(event);
    }

    fn flush_notices(&mut self, sink: &mut EventSink) {
        self.take_notices();
        for notice in self.queued.drain(..) {
            sink(RunEvent::Message {
                text: format!("{}: {}", notice.severity(), describe_db(&notice)),
            });
        }
    }

    fn take_notices(&mut self) {
        while let Ok(notice) = self.notices.try_recv() {
            self.queued.push_back(notice);
        }
    }

    fn discard_notices(&mut self) {
        self.take_notices();
        self.queued.clear();
    }

    /// Drops the "already a transaction in progress" warning the engine's own `BEGIN` causes
    /// inside the user's transaction.
    fn drop_begin_warning(&mut self) {
        self.take_notices();
        self.queued
            .retain(|n| n.code() != &SqlState::ACTIVE_SQL_TRANSACTION);
    }

    /// Streams an error unless it ended a cancelled run, which ends as cancelled instead.
    /// Returns whether it did.
    /// `at` is the script and the byte where the failing statement starts, for the offset.
    fn report(
        &mut self,
        sink: &mut EventSink,
        error: &tokio_postgres::Error,
        at: Option<(&str, usize)>,
    ) -> bool {
        let cancel = self.shared.cancel_requested.load(Ordering::SeqCst);
        if cancel && (error.code() == Some(&SqlState::QUERY_CANCELED) || error.is_closed()) {
            self.flush_notices(sink);
            return true;
        }
        let offset = match (error.as_db_error().and_then(DbError::position), at) {
            (Some(ErrorPosition::Original(position)), Some((script, start))) => {
                script::error_offset(script, start, *position)
            }
            _ => None,
        };
        let code = error.code().map(|c| c.code().to_string());
        self.emit(
            sink,
            RunEvent::Error {
                message: describe_error(error),
                code,
                offset,
            },
        );
        false
    }

    fn finish(&mut self, sink: &mut EventSink, started: Instant, cancelled: bool) {
        let in_transaction = self.shared.in_transaction.load(Ordering::SeqCst);
        self.shared.busy.store(false, Ordering::SeqCst);
        self.emit(
            sink,
            RunEvent::Done {
                elapsed_ms: started.elapsed().as_millis() as u64,
                in_transaction,
                cancelled,
            },
        );
    }
}

pub(super) fn describe_error(error: &tokio_postgres::Error) -> String {
    match error.as_db_error() {
        Some(db) => describe_db(db),
        None if error.is_closed() => "The connection to the server was lost.".into(),
        None => error.to_string(),
    }
}

fn describe_db(db: &DbError) -> String {
    let mut text = db.message().to_string();
    if let Some(detail) = db.detail() {
        text.push_str(&format!("\nDETAIL: {detail}"));
    }
    if let Some(hint) = db.hint() {
        text.push_str(&format!("\nHINT: {hint}"));
    }
    text
}

/// Whether a transaction block is open. Inside one, `now()` is the block's start and so differs
/// from the statement's own start; tokio-postgres does not expose the protocol's transaction
/// status. An aborted block refuses the query, which also means a block is open.
async fn transaction_open(client: &Client) -> Result<bool, tokio_postgres::Error> {
    match client.simple_query("SELECT now() <> statement_timestamp()").await {
        Ok(messages) => Ok(messages.iter().any(|m| {
            matches!(m, tokio_postgres::SimpleQueryMessage::Row(row) if row.get(0) == Some("t"))
        })),
        Err(e) if e.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION) => Ok(true),
        Err(e) => Err(e),
    }
}

async fn refresh_transaction(client: &Client, ctx: &Ctx) {
    // On a lost connection the last known state stays, so the commands can say a transaction was lost.
    if let Ok(open) = transaction_open(client).await {
        ctx.shared.in_transaction.store(open, Ordering::SeqCst);
    }
}

async fn worker(mut client: Client, mut rx: UnboundedReceiver<Command>, mut ctx: Ctx) {
    let mut queued: Option<Command> = None;
    loop {
        let command = match queued.take() {
            Some(command) => command,
            None => match rx.recv().await {
                Some(command) => command,
                None => break,
            },
        };
        match command {
            Command::Close => break,
            Command::Run {
                script,
                options,
                sink,
            } => {
                queued = run_script(&mut client, &mut rx, &mut ctx, &script, options, sink).await;
            }
            Command::FetchMore {
                result_index, sink, ..
            }
            | Command::Drain {
                result_index, sink, ..
            } => cursor_gone(&mut ctx, result_index, sink),
            Command::Schema { path, reply } => {
                let _ = reply.send(schema::children(&client, &ctx.database, &path).await);
            }
        }
    }
}

/// A result being read: its index, rows read so far, and a row read past the limit to learn
/// whether more remain.
struct Cursor {
    index: usize,
    read: u64,
    max_rows: usize,
    lookahead: Option<Vec<(Cell, Option<Full>)>>,
}

/// A row-returning statement's open portal and the transaction it lives in. `owned` is a
/// transaction the engine began for it, committed when the portal closes; otherwise the
/// transaction is the user's and is left as it is.
struct Open<'a> {
    tx: Transaction<'a>,
    portal: Portal,
    owned: bool,
}

impl Open<'_> {
    /// Closes the portal and ends an owned transaction: commit when the statement succeeded,
    /// rollback when it failed.
    async fn close(self, ok: bool) -> Result<(), tokio_postgres::Error> {
        let Open { tx, portal, owned } = self;
        drop(portal);
        if !owned {
            // The user's transaction: dropping a `Transaction` would roll it back.
            std::mem::forget(tx);
            return Ok(());
        }
        if ok {
            tx.commit().await
        } else {
            tx.rollback().await
        }
    }
}

/// Runs one script. Returns a command that arrived while a cursor was held open, for the
/// worker to handle next.
async fn run_script(
    client: &mut Client,
    rx: &mut UnboundedReceiver<Command>,
    ctx: &mut Ctx,
    script: &str,
    options: RunOptions,
    mut sink: EventSink,
) -> Option<Command> {
    let started = Instant::now();
    lock_results(&ctx.shared).clear();
    ctx.discard_notices();
    let statements = script::split(script);
    let mut next_index = 0;
    let mut cancelled = false;
    for (i, span) in statements.iter().enumerate() {
        let text = &script[span.start..span.end];
        let fail = |ctx: &mut Ctx, sink: &mut EventSink, e: &tokio_postgres::Error| {
            ctx.report(sink, e, Some((script, span.start)))
        };
        let statement = match client.prepare(text).await {
            Ok(statement) => statement,
            Err(e) => {
                cancelled = fail(ctx, &mut sink, &e);
                break;
            }
        };
        if statement.columns().is_empty() {
            match client.execute(&statement, &[]).await {
                Ok(n) if script::is_dml(text) => {
                    let noun = if n == 1 { "row" } else { "rows" };
                    ctx.emit(
                        &mut sink,
                        RunEvent::Message {
                            text: format!("{n} {noun} affected"),
                        },
                    );
                }
                Ok(_) => {}
                Err(e) => {
                    cancelled = fail(ctx, &mut sink, &e);
                    break;
                }
            }
            continue;
        }

        let index = next_index;
        next_index += 1;
        let columns = describe(&statement);
        ctx.emit(
            &mut sink,
            RunEvent::ResultStart {
                result_index: index,
                columns: columns.clone(),
            },
        );
        lock_results(&ctx.shared).push(KeptResult {
            columns,
            rows: Vec::new(),
            full: HashMap::new(),
        });
        let mut cursor = Cursor {
            index,
            read: 0,
            max_rows: options.max_rows,
            lookahead: None,
        };
        let end = |ctx: &mut Ctx, sink: &mut EventSink, cursor: &Cursor, more: bool| {
            ctx.emit(
                sink,
                RunEvent::ResultEnd {
                    result_index: cursor.index,
                    row_count: cursor.read,
                    more,
                },
            );
        };

        // A procedure that commits inside cannot run in a transaction block, so CALL (one row
        // at most) is read whole without a portal.
        if script::first_keyword(text) == "CALL" {
            match read_all(
                client,
                &statement,
                &mut cursor,
                options.limit,
                ctx,
                &mut sink,
            )
            .await
            {
                Ok(()) => end(ctx, &mut sink, &cursor, false),
                Err(e) => {
                    end(ctx, &mut sink, &cursor, false);
                    cancelled = fail(ctx, &mut sink, &e);
                    break;
                }
            }
            continue;
        }

        let open = match open_portal(client, &statement, ctx).await {
            Ok(open) => open,
            Err(e) => {
                end(ctx, &mut sink, &cursor, false);
                cancelled = fail(ctx, &mut sink, &e);
                break;
            }
        };
        match read_portal(&open, &mut cursor, options.limit, ctx, &mut sink).await {
            Err(e) => {
                end(ctx, &mut sink, &cursor, false);
                let _ = open.close(false).await;
                cancelled = fail(ctx, &mut sink, &e);
                break;
            }
            Ok(true) if i + 1 == statements.len() && script::can_hold(text) => {
                end(ctx, &mut sink, &cursor, true);
                ctx.shared
                    .in_transaction
                    .store(!open.owned, Ordering::SeqCst);
                ctx.finish(&mut sink, started, false);
                drop(sink);
                return hold(open, rx, ctx, cursor).await;
            }
            Ok(more) => {
                end(ctx, &mut sink, &cursor, false);
                if more {
                    let why = if i + 1 == statements.len() {
                        "a statement that may change data cannot keep its result open"
                    } else {
                        "only a script's last result can fetch more"
                    };
                    let text = format!(
                        "Result {} stopped at the {}-row limit; {why}.",
                        index + 1,
                        options.limit
                    );
                    ctx.emit(&mut sink, RunEvent::Message { text });
                }
                if let Err(e) = open.close(true).await {
                    cancelled = fail(ctx, &mut sink, &e);
                    break;
                }
            }
        }
    }
    refresh_transaction(client, ctx).await;
    ctx.finish(&mut sink, started, cancelled);
    None
}

fn describe(statement: &Statement) -> Vec<Column> {
    statement
        .columns()
        .iter()
        .map(|c| Column {
            name: c.name().to_string(),
            type_name: c.type_().name().to_string(),
            nullable: None,
            json: values::is_json(c.type_()),
        })
        .collect()
}

/// Binds a statement to a portal. A portal outlives one exchange only inside a transaction
/// block, so outside the user's own this begins one. Inside the user's, `Client::transaction`
/// is still the only way to a portal; its `BEGIN` there is a no-op whose warning is dropped.
async fn open_portal<'a>(
    client: &'a mut Client,
    statement: &Statement,
    ctx: &mut Ctx,
) -> Result<Open<'a>, tokio_postgres::Error> {
    let users = transaction_open(client).await?;
    let tx = client.transaction().await?;
    if users {
        ctx.drop_begin_warning();
    }
    let portal = match tx.bind(statement, &[]).await {
        Ok(portal) => portal,
        Err(e) => {
            if users {
                std::mem::forget(tx);
            } else {
                let _ = tx.rollback().await;
            }
            return Err(e);
        }
    };
    Ok(Open {
        tx,
        portal,
        owned: !users,
    })
}

/// Reads up to `limit` rows from the portal, streaming them in batches, then one more to learn
/// whether rows remain. Returns whether they do.
async fn read_portal(
    open: &Open<'_>,
    cursor: &mut Cursor,
    limit: usize,
    ctx: &mut Ctx,
    sink: &mut EventSink,
) -> Result<bool, tokio_postgres::Error> {
    let mut taken = 0;
    if taken < limit {
        if let Some(row) = cursor.lookahead.take() {
            let mut pending = Vec::new();
            keep(&ctx.shared, cursor, row, &mut pending);
            taken += 1;
            ctx.emit(
                sink,
                RunEvent::Rows {
                    result_index: cursor.index,
                    rows: pending,
                },
            );
        }
    }
    while taken < limit {
        let want = (limit - taken).min(ROWS_PER_EVENT);
        let rows = open.tx.query_portal(&open.portal, want as i32).await?;
        let got = rows.len();
        let mut pending = Vec::with_capacity(got);
        for row in &rows {
            keep(&ctx.shared, cursor, values::convert_row(row)?, &mut pending);
        }
        taken += got;
        if !pending.is_empty() {
            ctx.emit(
                sink,
                RunEvent::Rows {
                    result_index: cursor.index,
                    rows: pending,
                },
            );
        }
        if got < want {
            return Ok(false);
        }
    }
    if cursor.lookahead.is_some() {
        return Ok(true);
    }
    let rows = open.tx.query_portal(&open.portal, 1).await?;
    match rows.first() {
        Some(row) => {
            cursor.lookahead = Some(values::convert_row(row)?);
            Ok(true)
        }
        None => Ok(false),
    }
}

async fn read_all(
    client: &Client,
    statement: &Statement,
    cursor: &mut Cursor,
    limit: usize,
    ctx: &mut Ctx,
    sink: &mut EventSink,
) -> Result<(), tokio_postgres::Error> {
    let rows = client.query(statement, &[]).await?;
    let mut pending = Vec::new();
    for row in rows.iter().take(limit) {
        keep(&ctx.shared, cursor, values::convert_row(row)?, &mut pending);
        if pending.len() == ROWS_PER_EVENT {
            ctx.emit(
                sink,
                RunEvent::Rows {
                    result_index: cursor.index,
                    rows: std::mem::take(&mut pending),
                },
            );
        }
    }
    if !pending.is_empty() {
        ctx.emit(
            sink,
            RunEvent::Rows {
                result_index: cursor.index,
                rows: pending,
            },
        );
    }
    Ok(())
}

fn keep(
    shared: &Shared,
    cursor: &mut Cursor,
    row: Vec<(Cell, Option<Full>)>,
    pending: &mut Vec<Vec<Cell>>,
) {
    let mut results = lock_results(shared);
    let kept = results
        .get_mut(cursor.index)
        .filter(|k| k.rows.len() < cursor.max_rows);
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
    cursor.read += 1;
    pending.push(cells);
}

/// Keeps a result's portal open for Fetch more until another command arrives, the result ends,
/// or it sits idle for `CURSOR_IDLE`. Closing commits a transaction the engine began, which for a
/// read-only statement changes nothing.
async fn hold(
    open: Open<'_>,
    rx: &mut UnboundedReceiver<Command>,
    ctx: &mut Ctx,
    mut cursor: Cursor,
) -> Option<Command> {
    let next = loop {
        let command = match tokio::time::timeout(CURSOR_IDLE, rx.recv()).await {
            Ok(Some(command)) => command,
            Ok(None) => break Some(Command::Close),
            Err(_) => break None,
        };
        match command {
            Command::FetchMore {
                result_index,
                limit,
                mut sink,
            } if result_index == cursor.index => {
                let started = Instant::now();
                match read_portal(&open, &mut cursor, limit, ctx, &mut sink).await {
                    Ok(more) => {
                        ctx.emit(
                            &mut sink,
                            RunEvent::ResultEnd {
                                result_index,
                                row_count: cursor.read,
                                more,
                            },
                        );
                        if !more {
                            let _ = open.close(true).await;
                            ctx.finish(&mut sink, started, false);
                            return None;
                        }
                        ctx.finish(&mut sink, started, false);
                    }
                    Err(e) => {
                        ctx.emit(
                            &mut sink,
                            RunEvent::ResultEnd {
                                result_index,
                                row_count: cursor.read,
                                more: false,
                            },
                        );
                        let _ = open.close(false).await;
                        let cancelled = ctx.report(&mut sink, &e, None);
                        ctx.finish(&mut sink, started, cancelled);
                        return None;
                    }
                }
            }
            Command::Drain {
                result_index,
                rows,
                sink,
            } if result_index == cursor.index => {
                drain(open, ctx, cursor, rows, sink).await;
                return None;
            }
            Command::FetchMore {
                result_index, sink, ..
            }
            | Command::Drain {
                result_index, sink, ..
            } => cursor_gone(ctx, result_index, sink),
            other => break Some(other),
        }
    };
    let _ = open.close(true).await;
    next
}

enum DrainStop {
    Db(tokio_postgres::Error),
    Sink(String),
    Cancelled,
}

/// Reads the held cursor to its end into `rows`, then closes it as a fetched-out result closes.
async fn drain(
    open: Open<'_>,
    ctx: &mut Ctx,
    mut cursor: Cursor,
    rows: RowSink,
    mut sink: EventSink,
) {
    let started = Instant::now();
    let kept = lock_results(&ctx.shared)
        .get(cursor.index)
        .map_or(0, |k| k.rows.len() as u64);
    if cursor.read > kept {
        ctx.emit(
            &mut sink,
            RunEvent::Error {
                message: "Rows past database.maxRows were not kept; run the query again to save                           all rows."
                    .into(),
                code: None,
                offset: None,
            },
        );
        let _ = open.close(true).await;
        ctx.finish(&mut sink, started, false);
        return;
    }
    let cancelled = match drain_portal(&open, &mut cursor, &ctx.shared, rows).await {
        Ok(()) => {
            let _ = open.close(true).await;
            false
        }
        Err(DrainStop::Sink(message)) => {
            let _ = open.close(true).await;
            ctx.emit(
                &mut sink,
                RunEvent::Error {
                    message,
                    code: None,
                    offset: None,
                },
            );
            false
        }
        Err(DrainStop::Cancelled) => {
            let _ = open.close(false).await;
            true
        }
        Err(DrainStop::Db(e)) => {
            let _ = open.close(false).await;
            ctx.report(&mut sink, &e, None)
        }
    };
    ctx.finish(&mut sink, started, cancelled);
}

async fn drain_portal(
    open: &Open<'_>,
    cursor: &mut Cursor,
    shared: &Shared,
    mut rows: RowSink,
) -> Result<(), DrainStop> {
    if let Some(row) = cursor.lookahead.take() {
        let row = row.iter().map(|(cell, full)| whole(cell, full.as_ref()));
        rows(row.collect()).map_err(DrainStop::Sink)?;
    }
    loop {
        // A cancel that lands between batches finds no query running on the server, so the
        // flag is what stops a drain whose time goes to writing rows.
        if shared.cancel_requested.load(Ordering::SeqCst) {
            return Err(DrainStop::Cancelled);
        }
        let batch = open
            .tx
            .query_portal(&open.portal, DRAIN_BATCH)
            .await
            .map_err(DrainStop::Db)?;
        for row in &batch {
            let row = values::convert_row_whole(row).map_err(DrainStop::Db)?;
            rows(row).map_err(DrainStop::Sink)?;
        }
        if batch.len() < DRAIN_BATCH as usize {
            return Ok(());
        }
    }
}

fn cursor_gone(ctx: &mut Ctx, result_index: usize, mut sink: EventSink) {
    ctx.emit(
        &mut sink,
        RunEvent::Error {
            message: format!(
                "Result {} is no longer open; run the query again.",
                result_index + 1
            ),
            code: None,
            offset: None,
        },
    );
    ctx.finish(&mut sink, Instant::now(), false);
}

#[cfg(test)]
mod live_tests;
