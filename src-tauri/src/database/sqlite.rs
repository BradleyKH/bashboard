//! The SQLite engine (docs/design/database.md section 3.36). Each session owns its connection on a
//! dedicated thread fed by a command queue, because a result set that stopped at the row limit
//! keeps its cursor open between `run` and `fetch_more`, and that cursor borrows the connection.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::fallible_iterator::FallibleIterator;
use rusqlite::types::ValueRef;
use rusqlite::{Batch, Connection, ErrorCode, InterruptHandle, OpenFlags, Rows, Statement};

use super::{
    Cell, CellValue, Column, ConnectionRecord, CutValue, EventSink, FullCell, Interrupter,
    ResultSnapshot, RowSink, RunEvent, RunOptions, SchemaKind, SchemaNode, Session, SessionInfo,
};

/// An open cursor nobody fetches from is closed after this long, releasing its read lock.
const CURSOR_IDLE: Duration = Duration::from_secs(10 * 60);
const ROWS_PER_EVENT: usize = 200;
const TEXT_CUT_BYTES: usize = 64 * 1024;
const BLOB_CUT_BYTES: usize = 256;
/// The largest integer a double holds exactly, so the page can show it as a number.
const MAX_SAFE_INTEGER: u64 = 1 << 53;

enum Command {
    Run { script: String, options: RunOptions, sink: EventSink },
    FetchMore { result_index: usize, limit: usize, sink: EventSink },
    Drain { result_index: usize, rows: RowSink, sink: EventSink },
    Schema { path: Vec<String>, reply: Sender<Result<Vec<SchemaNode>, String>> },
    Close,
}

/// A cut cell's whole value, kept for the cell viewer.
enum Full {
    Text(String),
    Binary(Vec<u8>),
}

struct KeptResult {
    columns: Vec<Column>,
    rows: Vec<Vec<Cell>>,
    full: HashMap<(usize, usize), Full>,
}

/// State the worker thread writes and the session's callers read without queueing behind a run.
struct Shared {
    results: Mutex<Vec<KeptResult>>,
    in_transaction: AtomicBool,
    /// Set from a run's or fetch's submission until its `done`, so a late cancel does not land on
    /// the next run.
    busy: AtomicBool,
}

struct SqliteInterrupter {
    handle: InterruptHandle,
    shared: Arc<Shared>,
}

impl Interrupter for SqliteInterrupter {
    fn interrupt(&self) {
        if self.shared.busy.load(Ordering::SeqCst) {
            self.handle.interrupt();
        }
    }
}

pub struct SqliteSession {
    tx: Sender<Command>,
    info: SessionInfo,
    shared: Arc<Shared>,
    interrupter: Arc<SqliteInterrupter>,
}

impl SqliteSession {
    pub fn open(connection: &ConnectionRecord) -> Result<Self, String> {
        let path = connection.path.as_deref().unwrap_or_default().trim();
        // Without SQLITE_OPEN_CREATE a mistyped path fails here instead of making an empty file.
        if !Path::new(path).is_file() {
            return Err(format!("The database file {path} does not exist."));
        }
        let mode = if connection.read_only {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        };
        let conn = Connection::open_with_flags(path, mode | OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .map_err(|e| format!("Could not open {path}: {}", describe_error(&e)))?;
        let shared = Arc::new(Shared {
            results: Mutex::new(Vec::new()),
            in_transaction: AtomicBool::new(false),
            busy: AtomicBool::new(false),
        });
        let interrupter =
            Arc::new(SqliteInterrupter { handle: conn.get_interrupt_handle(), shared: shared.clone() });
        let (tx, rx) = mpsc::channel();
        let worker_shared = shared.clone();
        thread::Builder::new()
            .name("db-sqlite".into())
            .spawn(move || worker(conn, rx, worker_shared))
            .map_err(|e| format!("Could not start the database thread: {e}"))?;
        Ok(SqliteSession {
            tx,
            info: SessionInfo {
                server_version: format!("SQLite {}", rusqlite::version()),
                database: "main".into(),
                read_only_enforced: connection.read_only,
                in_transaction: false,
                databases: false,
            },
            shared,
            interrupter,
        })
    }

    fn send(&self, command: Command) -> Result<(), String> {
        self.tx.send(command).map_err(|_| "The database session is closed.".to_string())
    }
}

impl Session for SqliteSession {
    fn info(&self) -> SessionInfo {
        SessionInfo { in_transaction: self.in_transaction(), ..self.info.clone() }
    }

    fn run(&self, script: String, options: RunOptions, sink: EventSink) -> Result<(), String> {
        self.shared.busy.store(true, Ordering::SeqCst);
        self.send(Command::Run { script, options, sink })
    }

    fn fetch_more(&self, result_index: usize, limit: usize, sink: EventSink) -> Result<(), String> {
        self.shared.busy.store(true, Ordering::SeqCst);
        self.send(Command::FetchMore { result_index, limit, sink })
    }

    fn drain(&self, result_index: usize, rows: RowSink, sink: EventSink) -> Result<(), String> {
        self.shared.busy.store(true, Ordering::SeqCst);
        self.send(Command::Drain { result_index, rows, sink })
    }

    fn in_transaction(&self) -> bool {
        self.shared.in_transaction.load(Ordering::SeqCst)
    }

    fn interrupter(&self) -> Arc<dyn Interrupter> {
        self.interrupter.clone()
    }

    fn cell_value(&self, result_index: usize, row: usize, col: usize) -> Option<CellValue> {
        let results = self.shared.results.lock().unwrap_or_else(|e| e.into_inner());
        let kept = results.get(result_index)?;
        if let Some(full) = kept.full.get(&(row, col)) {
            return Some(match full {
                Full::Text(text) => CellValue { text: Some(text.clone()), binary: false },
                Full::Binary(bytes) => CellValue { text: Some(hex(bytes)), binary: true },
            });
        }
        Some(match kept.rows.get(row)?.get(col)? {
            Cell::Null => CellValue { text: None, binary: false },
            Cell::Bool(b) => CellValue { text: Some(b.to_string()), binary: false },
            Cell::Number(n) => CellValue { text: Some(n.to_string()), binary: false },
            Cell::Text(text) => CellValue { text: Some(text.clone()), binary: false },
            // A cut cell with no kept full value is a blob short enough that its hex is whole.
            Cell::Cut(cut) => CellValue { text: Some(cut.cut.clone()), binary: cut.binary },
        })
    }

    fn schema(&self, path: &[String]) -> Result<Vec<SchemaNode>, String> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::Schema { path: path.to_vec(), reply })?;
        answer.recv().map_err(|_| "The database session is closed.".to_string())?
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
                    .map(|(c, cell)| match (cell, kept.full.get(&(r, c))) {
                        (_, Some(Full::Text(text))) => FullCell::Text(text.clone()),
                        (_, Some(Full::Binary(bytes))) => FullCell::Binary(bytes.clone()),
                        (Cell::Null, None) => FullCell::Null,
                        (Cell::Bool(b), None) => FullCell::Bool(*b),
                        (Cell::Number(n), None) => FullCell::Number(*n),
                        (Cell::Text(text), None) => FullCell::Text(text.clone()),
                        // A cut cell with no kept full value is a blob whose hex is whole.
                        (Cell::Cut(cut), None) => FullCell::Binary(unhex(&cut.cut)),
                    })
                    .collect()
            })
            .collect();
        Some(ResultSnapshot { columns: kept.columns.clone(), rows })
    }

    fn switch_database(&self, _name: &str) -> Result<(), String> {
        Err("A SQLite connection has no other database to switch to.".into())
    }

    fn close(&self) {
        self.interrupter.handle.interrupt();
        let _ = self.tx.send(Command::Close);
    }
}

impl Drop for SqliteSession {
    fn drop(&mut self) {
        self.close();
    }
}

fn worker(conn: Connection, rx: Receiver<Command>, shared: Arc<Shared>) {
    let mut queued: Option<Command> = None;
    loop {
        let command = match queued.take() {
            Some(command) => command,
            None => match rx.recv() {
                Ok(command) => command,
                Err(_) => break,
            },
        };
        match command {
            Command::Close => break,
            Command::Run { script, options, sink } => {
                queued = run_script(&conn, &rx, &shared, &script, options, sink);
            }
            Command::FetchMore { result_index, sink, .. } | Command::Drain { result_index, sink, .. } => {
                cursor_gone(&conn, &shared, result_index, sink);
            }
            Command::Schema { path, reply } => {
                let _ = reply.send(schema(&conn, &path));
            }
        }
    }
}

/// A result set being read: its index, rows read so far, and the row read past the limit to
/// learn whether more remain.
struct Cursor {
    index: usize,
    read: u64,
    max_rows: usize,
    lookahead: Option<Vec<(Cell, Option<Full>)>>,
}

/// Runs one script. Returns a command that arrived while a cursor was held open, for the worker
/// to handle next.
fn run_script(
    conn: &Connection,
    rx: &Receiver<Command>,
    shared: &Shared,
    script: &str,
    options: RunOptions,
    mut sink: EventSink,
) -> Option<Command> {
    let started = Instant::now();
    lock_results(shared).clear();
    let mut batch = Batch::new(conn, script);
    let mut peeked: Option<rusqlite::Result<Option<Statement>>> = None;
    let mut next_index = 0;
    let mut cancelled = false;
    loop {
        let next = match peeked.take() {
            Some(next) => next,
            None => batch.next(),
        };
        let mut stmt = match next {
            Ok(Some(stmt)) => stmt,
            Ok(None) => break,
            Err(e) => {
                cancelled = report(&mut sink, e, Some(script));
                break;
            }
        };
        if stmt.column_count() == 0 {
            let dml = is_dml(&stmt);
            match stmt.raw_execute() {
                Ok(_) if dml => {
                    let n = conn.changes();
                    let noun = if n == 1 { "row" } else { "rows" };
                    sink(RunEvent::Message { text: format!("{n} {noun} affected") });
                }
                Ok(_) => {}
                Err(e) => {
                    cancelled = report(&mut sink, e, None);
                    break;
                }
            }
            continue;
        }

        let index = next_index;
        next_index += 1;
        let columns = describe(&stmt);
        sink(RunEvent::ResultStart { result_index: index, columns: columns.clone() });
        lock_results(shared).push(KeptResult { columns, rows: Vec::new(), full: HashMap::new() });
        let mut cursor = Cursor { index, read: 0, max_rows: options.max_rows, lookahead: None };
        let mut rows = stmt.raw_query();
        match read_rows(&mut rows, &mut cursor, options.limit, &mut sink, shared) {
            Err(e) => {
                sink(RunEvent::ResultEnd { result_index: index, row_count: cursor.read, more: false });
                cancelled = report(&mut sink, e, None);
                break;
            }
            Ok(false) => {
                sink(RunEvent::ResultEnd { result_index: index, row_count: cursor.read, more: false });
            }
            Ok(true) => {
                // Only a script's last result set can stay open: the next statement runs on the
                // same connection, and stepping it while this cursor waits would interleave the
                // two. So a result that hits the limit with statements after it ends here, and the
                // script goes on.
                let following = batch.next();
                if !matches!(following, Ok(None)) {
                    sink(RunEvent::ResultEnd { result_index: index, row_count: cursor.read, more: false });
                    sink(RunEvent::Message {
                        text: format!(
                            "Result {} stopped at the {}-row limit; only a script's last result can fetch more.",
                            index + 1,
                            options.limit
                        ),
                    });
                    peeked = Some(following);
                    continue;
                }
                sink(RunEvent::ResultEnd { result_index: index, row_count: cursor.read, more: true });
                finish(conn, shared, &mut sink, started, false);
                drop(sink);
                return hold(conn, rx, shared, &mut rows, &mut cursor);
            }
        }
    }
    finish(conn, shared, &mut sink, started, cancelled);
    None
}

/// Keeps a result's cursor open for Fetch more until another command arrives, the result ends,
/// or it sits idle for `CURSOR_IDLE`. Returning drops the cursor.
fn hold(
    conn: &Connection,
    rx: &Receiver<Command>,
    shared: &Shared,
    rows: &mut Rows,
    cursor: &mut Cursor,
) -> Option<Command> {
    loop {
        match rx.recv_timeout(CURSOR_IDLE) {
            Ok(Command::FetchMore { result_index, limit, mut sink }) => {
                if result_index != cursor.index {
                    cursor_gone(conn, shared, result_index, sink);
                    continue;
                }
                let started = Instant::now();
                match read_rows(rows, cursor, limit, &mut sink, shared) {
                    Ok(more) => {
                        sink(RunEvent::ResultEnd { result_index, row_count: cursor.read, more });
                        finish(conn, shared, &mut sink, started, false);
                        if !more {
                            return None;
                        }
                    }
                    Err(e) => {
                        sink(RunEvent::ResultEnd { result_index, row_count: cursor.read, more: false });
                        let cancelled = report(&mut sink, e, None);
                        finish(conn, shared, &mut sink, started, cancelled);
                        return None;
                    }
                }
            }
            // The drain runs here, so CURSOR_IDLE (only this recv_timeout) cannot close the cursor
            // under it. The cursor ends with the drain whatever the outcome.
            Ok(Command::Drain { result_index, rows: mut row_sink, sink }) => {
                if result_index != cursor.index {
                    cursor_gone(conn, shared, result_index, sink);
                    continue;
                }
                drain_cursor(conn, shared, rows, cursor, &mut row_sink, sink);
                return None;
            }
            // Answered in place: reading the catalog does not disturb the open cursor.
            Ok(Command::Schema { path, reply }) => {
                let _ = reply.send(schema(conn, &path));
            }
            Ok(other) => return Some(other),
            Err(RecvTimeoutError::Timeout) => return None,
            Err(RecvTimeoutError::Disconnected) => return Some(Command::Close),
        }
    }
}

/// What stops a drain: the database, or the caller's row sink (a full disk).
enum DrainStop {
    Database(rusqlite::Error),
    Sink(String),
}

/// Hands the rest of a held cursor to `row_sink` whole, without touching the kept rows, and ends
/// with `done`.
fn drain_cursor(
    conn: &Connection,
    shared: &Shared,
    rows: &mut Rows,
    cursor: &mut Cursor,
    row_sink: &mut RowSink,
    mut sink: EventSink,
) {
    let started = Instant::now();
    let kept = lock_results(shared).get(cursor.index).map_or(0, |k| k.rows.len());
    // Rows streamed past max_rows were never kept, so kept rows plus the drain would skip them.
    if cursor.read > kept as u64 {
        sink(RunEvent::Error {
            message: "Rows past database.maxRows were not kept; run the query again to save all rows.".into(),
            code: None,
            offset: None,
        });
        finish(conn, shared, &mut sink, started, false);
        return;
    }
    let mut cancelled = false;
    match drain_rows(rows, cursor, row_sink) {
        Ok(()) => {}
        Err(DrainStop::Database(e)) => cancelled = report(&mut sink, e, None),
        Err(DrainStop::Sink(message)) => sink(RunEvent::Error { message, code: None, offset: None }),
    }
    finish(conn, shared, &mut sink, started, cancelled);
}

fn drain_rows(rows: &mut Rows, cursor: &mut Cursor, row_sink: &mut RowSink) -> Result<(), DrainStop> {
    loop {
        let row = match cursor.lookahead.take() {
            Some(row) => row,
            None => match rows.next().map_err(DrainStop::Database)? {
                Some(row) => convert_row(row).map_err(DrainStop::Database)?,
                None => return Ok(()),
            },
        };
        cursor.read += 1;
        row_sink(row.into_iter().map(|(cell, full)| whole_cell(cell, full)).collect())
            .map_err(DrainStop::Sink)?;
    }
}

/// A converted value with its cut undone, as `result_snapshot` restores kept rows.
fn whole_cell(cell: Cell, full: Option<Full>) -> FullCell {
    match (cell, full) {
        (_, Some(Full::Text(text))) => FullCell::Text(text),
        (_, Some(Full::Binary(bytes))) => FullCell::Binary(bytes),
        (Cell::Null, None) => FullCell::Null,
        (Cell::Bool(b), None) => FullCell::Bool(b),
        (Cell::Number(n), None) => FullCell::Number(n),
        (Cell::Text(text), None) => FullCell::Text(text),
        // A cut cell with no full value is a blob whose hex is whole.
        (Cell::Cut(cut), None) => FullCell::Binary(unhex(&cut.cut)),
    }
}

fn cursor_gone(conn: &Connection, shared: &Shared, result_index: usize, mut sink: EventSink) {
    sink(RunEvent::Error {
        message: format!("Result {} is no longer open; run the query again.", result_index + 1),
        code: None,
        offset: None,
    });
    finish(conn, shared, &mut sink, Instant::now(), false);
}

fn finish(conn: &Connection, shared: &Shared, sink: &mut EventSink, started: Instant, cancelled: bool) {
    let in_transaction = !conn.is_autocommit();
    shared.in_transaction.store(in_transaction, Ordering::SeqCst);
    shared.busy.store(false, Ordering::SeqCst);
    sink(RunEvent::Done {
        elapsed_ms: started.elapsed().as_millis() as u64,
        in_transaction,
        cancelled,
    });
}

/// Reads up to `limit` rows, streaming them in batches, then reads one more to learn whether rows
/// remain. Returns whether they do.
fn read_rows(
    rows: &mut Rows,
    cursor: &mut Cursor,
    limit: usize,
    sink: &mut EventSink,
    shared: &Shared,
) -> rusqlite::Result<bool> {
    let mut pending: Vec<Vec<Cell>> = Vec::new();
    let outcome = read_into(rows, cursor, limit, sink, shared, &mut pending);
    if !pending.is_empty() {
        sink(RunEvent::Rows { result_index: cursor.index, rows: pending });
    }
    outcome
}

fn read_into(
    rows: &mut Rows,
    cursor: &mut Cursor,
    limit: usize,
    sink: &mut EventSink,
    shared: &Shared,
    pending: &mut Vec<Vec<Cell>>,
) -> rusqlite::Result<bool> {
    let mut taken = 0;
    while taken < limit {
        let row = match cursor.lookahead.take() {
            Some(row) => row,
            None => match rows.next()? {
                Some(row) => convert_row(row)?,
                None => return Ok(false),
            },
        };
        keep(shared, cursor, row, pending);
        taken += 1;
        if pending.len() == ROWS_PER_EVENT {
            sink(RunEvent::Rows { result_index: cursor.index, rows: std::mem::take(pending) });
        }
    }
    if cursor.lookahead.is_some() {
        return Ok(true);
    }
    match rows.next()? {
        Some(row) => {
            cursor.lookahead = Some(convert_row(row)?);
            Ok(true)
        }
        None => Ok(false),
    }
}

fn keep(shared: &Shared, cursor: &mut Cursor, row: Vec<(Cell, Option<Full>)>, pending: &mut Vec<Vec<Cell>>) {
    let mut results = lock_results(shared);
    let kept = results.get_mut(cursor.index).filter(|k| k.rows.len() < cursor.max_rows);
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

fn convert_row(row: &rusqlite::Row) -> rusqlite::Result<Vec<(Cell, Option<Full>)>> {
    let count = row.as_ref().column_count();
    (0..count).map(|i| row.get_ref(i).map(convert_value)).collect()
}

fn convert_value(value: ValueRef) -> (Cell, Option<Full>) {
    match value {
        ValueRef::Null => (Cell::Null, None),
        ValueRef::Integer(i) if i.unsigned_abs() <= MAX_SAFE_INTEGER => (Cell::Number(i as f64), None),
        ValueRef::Integer(i) => (Cell::Text(i.to_string()), None),
        ValueRef::Real(f) if f.is_finite() => (Cell::Number(f), None),
        ValueRef::Real(f) => {
            let text = if f.is_nan() { "NaN" } else if f > 0.0 { "Infinity" } else { "-Infinity" };
            (Cell::Text(text.into()), None)
        }
        ValueRef::Text(bytes) => {
            let text = String::from_utf8_lossy(bytes);
            if text.len() <= TEXT_CUT_BYTES {
                return (Cell::Text(text.into_owned()), None);
            }
            let mut end = TEXT_CUT_BYTES;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            let cut = CutValue {
                cut: text[..end].to_string(),
                full_length: text.chars().count() as u64,
                binary: false,
            };
            (Cell::Cut(cut), Some(Full::Text(text.into_owned())))
        }
        ValueRef::Blob(bytes) => {
            let cut = CutValue {
                cut: hex(&bytes[..bytes.len().min(BLOB_CUT_BYTES)]),
                full_length: bytes.len() as u64,
                binary: true,
            };
            let full = (bytes.len() > BLOB_CUT_BYTES).then(|| Full::Binary(bytes.to_vec()));
            (Cell::Cut(cut), full)
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0xf) as usize] as char);
    }
    out
}

fn unhex(digits: &str) -> Vec<u8> {
    digits
        .as_bytes()
        .chunks_exact(2)
        .filter_map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

const TABLES: &str = "Tables";
const VIEWS: &str = "Views";
const INDEXES: &str = "Indexes";

/// The children of a schema tree node. The root holds main's folders and then one `database`
/// node per attached database, which holds the same folders. A folder name in first place means
/// main, so an attached database named like a folder is shadowed.
fn schema(conn: &Connection, path: &[String]) -> Result<Vec<SchemaNode>, String> {
    let (database, rest) = match path.first().map(String::as_str) {
        None => return root_nodes(conn),
        Some(TABLES | VIEWS | INDEXES) => ("main", path),
        Some(name) => (name, &path[1..]),
    };
    match rest {
        [] => Ok(folders(path)),
        [folder] if folder == TABLES => objects(conn, database, "table", SchemaKind::Table, path),
        [folder] if folder == VIEWS => objects(conn, database, "view", SchemaKind::View, path),
        [folder] if folder == INDEXES => indexes(conn, database, path),
        [folder, object] if folder == TABLES || folder == VIEWS => columns(conn, database, object, path),
        _ => Err("That schema item does not exist.".into()),
    }
}

fn root_nodes(conn: &Connection) -> Result<Vec<SchemaNode>, String> {
    let mut nodes = folders(&[]);
    // seq 0 is main and 1 is temp; the rest are attached.
    let attached = query_strings(conn, "SELECT name FROM pragma_database_list WHERE seq > 1 ORDER BY seq", [])?;
    nodes.extend(attached.into_iter().map(|name| node(&[], name, SchemaKind::Database, true)));
    Ok(nodes)
}

fn folders(parent: &[String]) -> Vec<SchemaNode> {
    [TABLES, VIEWS, INDEXES]
        .into_iter()
        .map(|name| node(parent, name.to_string(), SchemaKind::Folder, true))
        .collect()
}

fn node(parent: &[String], name: String, kind: SchemaKind, expandable: bool) -> SchemaNode {
    let mut path = parent.to_vec();
    path.push(name.clone());
    SchemaNode { name, kind, path, expandable, detail: None, primary_key: false, nullable: None }
}

fn quote(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

fn query_strings<P: rusqlite::Params>(conn: &Connection, sql: &str, params: P) -> Result<Vec<String>, String> {
    let run = || -> rusqlite::Result<Vec<String>> {
        let mut stmt = conn.prepare(sql)?;
        let names = stmt.query_map(params, |row| row.get::<_, String>(0))?;
        names.collect()
    };
    run().map_err(|e| describe_error(&e))
}

fn objects(
    conn: &Connection,
    database: &str,
    object_type: &str,
    kind: SchemaKind,
    parent: &[String],
) -> Result<Vec<SchemaNode>, String> {
    let sql = format!(
        "SELECT name FROM {}.sqlite_schema WHERE type = ?1 AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name",
        quote(database)
    );
    let names = query_strings(conn, &sql, [object_type])?;
    Ok(names.into_iter().map(|name| node(parent, name, kind, true)).collect())
}

fn indexes(conn: &Connection, database: &str, parent: &[String]) -> Result<Vec<SchemaNode>, String> {
    let sql = format!("SELECT name FROM {}.sqlite_schema WHERE type = 'index' ORDER BY name", quote(database));
    query_strings(conn, &sql, [])?
        .into_iter()
        .map(|name| {
            let columns = query_strings(
                conn,
                "SELECT coalesce(name, '<expression>') FROM pragma_index_info(?1, ?2) ORDER BY seqno",
                [name.as_str(), database],
            )?;
            let mut index = node(parent, name, SchemaKind::Index, false);
            index.detail = Some(columns.join(", "));
            Ok(index)
        })
        .collect()
}

fn columns(conn: &Connection, database: &str, object: &str, parent: &[String]) -> Result<Vec<SchemaNode>, String> {
    let run = || -> rusqlite::Result<Vec<(String, String, bool, i64)>> {
        let mut stmt = conn.prepare("SELECT name, type, \"notnull\", pk FROM pragma_table_info(?1, ?2) ORDER BY cid")?;
        let rows = stmt.query_map([object, database], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?;
        rows.collect()
    };
    let rows = run().map_err(|e| describe_error(&e))?;
    Ok(rows
        .into_iter()
        .map(|(name, type_name, not_null, pk)| {
            let mut column = node(parent, name, SchemaKind::Column, false);
            column.detail = (!type_name.is_empty()).then_some(type_name);
            column.primary_key = pk > 0;
            column.nullable = Some(!not_null);
            column
        })
        .collect())
}

fn describe(stmt: &Statement) -> Vec<Column> {
    stmt.columns()
        .map(|c| {
            let type_name = c.decl_type().unwrap_or_default().to_string();
            let json = type_name.eq_ignore_ascii_case("json") || type_name.eq_ignore_ascii_case("jsonb");
            Column { name: c.name().to_string(), type_name, nullable: None, json }
        })
        .collect()
}

/// Whether a statement without result columns changes rows, so `changes()` describes it. DDL and
/// `BEGIN` leave `changes()` at the previous DML's count, which would mislabel them.
fn is_dml(stmt: &Statement) -> bool {
    let sql = stmt.expanded_sql().unwrap_or_default();
    let keyword: String = skip_comments(&sql)
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .to_ascii_uppercase();
    matches!(keyword.as_str(), "INSERT" | "UPDATE" | "DELETE" | "REPLACE" | "WITH")
}

fn skip_comments(mut sql: &str) -> &str {
    loop {
        sql = sql.trim_start();
        if let Some(rest) = sql.strip_prefix("--") {
            sql = rest.find('\n').map_or("", |i| &rest[i + 1..]);
        } else if let Some(rest) = sql.strip_prefix("/*") {
            sql = rest.find("*/").map_or("", |i| &rest[i + 2..]);
        } else {
            return sql;
        }
    }
}

/// Streams an error unless it is an interrupt, which ends the run as cancelled instead. Returns
/// whether it was one. `script` is given only for errors from preparing a statement, the only
/// ones whose position rusqlite reports relative to the remaining script.
fn report(sink: &mut EventSink, error: rusqlite::Error, script: Option<&str>) -> bool {
    if error.sqlite_error_code() == Some(ErrorCode::OperationInterrupted) {
        return true;
    }
    // sqlite_error() covers only SqliteFailure; a prepare error carries its code in SqlInputError.
    let code = match &error {
        rusqlite::Error::SqlInputError { error, .. } => Some(error),
        other => other.sqlite_error(),
    }
    .map(|e| code_name(e.extended_code).to_string());
    let offset = match (&error, script) {
        (rusqlite::Error::SqlInputError { sql, offset, .. }, Some(script)) => script_offset(script, sql, *offset),
        _ => None,
    };
    sink(RunEvent::Error { message: describe_error(&error), code, offset });
    false
}

fn describe_error(error: &rusqlite::Error) -> String {
    match error {
        rusqlite::Error::SqliteFailure(_, Some(msg)) => msg.clone(),
        rusqlite::Error::SqlInputError { msg, .. } => msg.clone(),
        other => other.to_string(),
    }
}

/// Maps an error position to UTF-16 units into the script. rusqlite reports a byte offset into the
/// text it was preparing, which `Batch` passes as the script's unprepared remainder.
fn script_offset(script: &str, prepared: &str, offset: i32) -> Option<usize> {
    if offset < 0 || !script.ends_with(prepared) {
        return None;
    }
    let mut byte = (script.len() - prepared.len() + offset as usize).min(script.len());
    while !script.is_char_boundary(byte) {
        byte -= 1;
    }
    Some(script[..byte].encode_utf16().count())
}

fn code_name(extended_code: i32) -> &'static str {
    match extended_code & 0xff {
        1 => "SQLITE_ERROR",
        2 => "SQLITE_INTERNAL",
        3 => "SQLITE_PERM",
        4 => "SQLITE_ABORT",
        5 => "SQLITE_BUSY",
        6 => "SQLITE_LOCKED",
        7 => "SQLITE_NOMEM",
        8 => "SQLITE_READONLY",
        9 => "SQLITE_INTERRUPT",
        10 => "SQLITE_IOERR",
        11 => "SQLITE_CORRUPT",
        12 => "SQLITE_NOTFOUND",
        13 => "SQLITE_FULL",
        14 => "SQLITE_CANTOPEN",
        15 => "SQLITE_PROTOCOL",
        17 => "SQLITE_SCHEMA",
        18 => "SQLITE_TOOBIG",
        19 => "SQLITE_CONSTRAINT",
        20 => "SQLITE_MISMATCH",
        21 => "SQLITE_MISUSE",
        22 => "SQLITE_NOLFS",
        23 => "SQLITE_AUTH",
        25 => "SQLITE_RANGE",
        26 => "SQLITE_NOTADB",
        _ => "SQLITE_ERROR",
    }
}

fn lock_results(shared: &Shared) -> std::sync::MutexGuard<'_, Vec<KeptResult>> {
    shared.results.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::super::{open_session, ConnectionRecord, Engine, Tag};
    use super::*;
    use std::path::PathBuf;

    struct TempDb(PathBuf);

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn temp_db(name: &str, setup: &str) -> TempDb {
        let path = std::env::temp_dir().join(format!("bashboard-db-{name}-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Connection::open(&path).unwrap().execute_batch(setup).unwrap();
        TempDb(path)
    }

    fn record(db: &TempDb, read_only: bool) -> ConnectionRecord {
        ConnectionRecord {
            id: "t".into(),
            name: "Test".into(),
            engine: Engine::Sqlite,
            host: None,
            port: None,
            database: None,
            user: None,
            path: Some(db.0.to_string_lossy().into_owned()),
            auth: None,
            token_command: None,
            save_password: false,
            tls: None,
            read_only,
            agent_access: false,
            tag: Tag::None,
            color: None,
        }
    }

    fn sink() -> (EventSink, Receiver<RunEvent>) {
        let (tx, rx) = mpsc::channel();
        (
            Box::new(move |event| {
                let _ = tx.send(event);
            }),
            rx,
        )
    }

    /// Collects events through `done`.
    fn collect(rx: Receiver<RunEvent>) -> Vec<RunEvent> {
        let mut events = Vec::new();
        loop {
            let event = rx.recv_timeout(Duration::from_secs(20)).expect("run finished");
            let done = matches!(event, RunEvent::Done { .. });
            events.push(event);
            if done {
                return events;
            }
        }
    }

    const OPTIONS: RunOptions = RunOptions { limit: 1000, max_rows: 100_000 };

    fn run(session: &dyn Session, sql: &str, options: RunOptions) -> Vec<RunEvent> {
        let (sink, rx) = sink();
        session.run(sql.into(), options, sink).unwrap();
        collect(rx)
    }

    fn rows_of(events: &[RunEvent], index: usize) -> Vec<Vec<Cell>> {
        events
            .iter()
            .filter_map(|e| match e {
                RunEvent::Rows { result_index, rows } if *result_index == index => Some(rows.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn done(events: &[RunEvent]) -> (bool, bool) {
        match events.last() {
            Some(RunEvent::Done { in_transaction, cancelled, .. }) => (*in_transaction, *cancelled),
            other => panic!("expected done, got {other:?}"),
        }
    }

    fn errors(events: &[RunEvent]) -> Vec<(String, Option<String>, Option<usize>)> {
        events
            .iter()
            .filter_map(|e| match e {
                RunEvent::Error { message, code, offset } => Some((message.clone(), code.clone(), *offset)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn converts_each_value_type() {
        let db = temp_db("types", "CREATE TABLE t (i INTEGER, r REAL, s TEXT, b BLOB, n TEXT);");
        let session = open_session(&record(&db, false), None, None).unwrap();
        let events = run(
            &*session,
            "INSERT INTO t VALUES (9007199254740993, 1.5, 'hi', randomblob(300), NULL);
             SELECT i, r, s, b, n, 42 AS small FROM t;",
            OPTIONS,
        );
        assert!(errors(&events).is_empty(), "{events:?}");
        match events.iter().find(|e| matches!(e, RunEvent::ResultStart { .. })) {
            Some(RunEvent::ResultStart { columns, .. }) => {
                assert_eq!(columns[0].type_name, "INTEGER");
                assert_eq!(columns[5].type_name, "");
            }
            _ => panic!("no resultStart"),
        }
        let rows = rows_of(&events, 0);
        let row = &rows[0];
        assert_eq!(row[0], Cell::Text("9007199254740993".into()));
        assert_eq!(row[1], Cell::Number(1.5));
        assert_eq!(row[2], Cell::Text("hi".into()));
        match &row[3] {
            Cell::Cut(cut) => {
                assert!(cut.binary);
                assert_eq!(cut.full_length, 300);
                assert_eq!(cut.cut.len(), 512);
            }
            other => panic!("blob was {other:?}"),
        }
        assert_eq!(row[4], Cell::Null);
        assert_eq!(row[5], Cell::Number(42.0));
        let full = session.cell_value(0, 0, 3).unwrap();
        assert!(full.binary);
        assert_eq!(full.text.unwrap().len(), 600);
        assert_eq!(session.cell_value(0, 0, 4).unwrap().text, None);
    }

    #[test]
    fn cuts_long_text_and_keeps_the_whole_value() {
        let db = temp_db("longtext", "");
        let session = open_session(&record(&db, false), None, None).unwrap();
        let events = run(&*session, "SELECT 'é' || printf('%.70000c', 'x') AS long;", OPTIONS);
        match &rows_of(&events, 0)[0][0] {
            Cell::Cut(cut) => {
                assert!(!cut.binary);
                assert_eq!(cut.full_length, 70_001);
                assert!(cut.cut.len() <= TEXT_CUT_BYTES);
            }
            other => panic!("text was {other:?}"),
        }
        assert_eq!(session.cell_value(0, 0, 0).unwrap().text.unwrap().chars().count(), 70_001);
    }

    #[test]
    fn two_statements_give_two_results_and_updates_report_rows_affected() {
        let db = temp_db("multi", "CREATE TABLE t (a INTEGER); INSERT INTO t VALUES (1), (2), (3);");
        let session = open_session(&record(&db, false), None, None).unwrap();
        let events = run(
            &*session,
            "SELECT a FROM t; SELECT count(*) FROM t; UPDATE t SET a = a + 1 WHERE a > 1; CREATE TABLE u (b);",
            OPTIONS,
        );
        assert_eq!(rows_of(&events, 0).len(), 3);
        assert_eq!(rows_of(&events, 1), vec![vec![Cell::Number(3.0)]]);
        let messages: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                RunEvent::Message { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(messages, vec!["2 rows affected"]);
    }

    #[test]
    fn stops_at_the_limit_and_fetches_more_to_the_end() {
        let db = temp_db("limit", "");
        let session = open_session(&record(&db, false), None, None).unwrap();
        let sql = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 450) SELECT x FROM c;";
        let events = run(&*session, sql, RunOptions { limit: 200, max_rows: 300 });
        assert_eq!(rows_of(&events, 0).len(), 200);
        assert!(events.contains(&RunEvent::ResultEnd { result_index: 0, row_count: 200, more: true }));

        let (sink1, rx1) = sink();
        session.fetch_more(0, 200, sink1).unwrap();
        let more = collect(rx1);
        assert_eq!(rows_of(&more, 0).first(), Some(&vec![Cell::Number(201.0)]));
        assert!(more.contains(&RunEvent::ResultEnd { result_index: 0, row_count: 400, more: true }));

        let (sink2, rx2) = sink();
        session.fetch_more(0, 200, sink2).unwrap();
        let last = collect(rx2);
        assert_eq!(rows_of(&last, 0).len(), 50);
        assert!(last.contains(&RunEvent::ResultEnd { result_index: 0, row_count: 450, more: false }));

        // The cursor is gone after the end, and the kept rows stop at max_rows.
        let (sink3, rx3) = sink();
        session.fetch_more(0, 200, sink3).unwrap();
        assert_eq!(errors(&collect(rx3)).len(), 1);
        assert!(session.cell_value(0, 299, 0).is_some());
        assert!(session.cell_value(0, 300, 0).is_none());
    }

    #[test]
    fn an_exact_limit_reports_no_more() {
        let db = temp_db("exact", "");
        let session = open_session(&record(&db, false), None, None).unwrap();
        let events = run(&*session, "SELECT 1 UNION ALL SELECT 2;", RunOptions { limit: 2, max_rows: 10 });
        assert!(events.contains(&RunEvent::ResultEnd { result_index: 0, row_count: 2, more: false }));
    }

    #[test]
    fn a_limited_result_before_another_statement_ends_and_the_script_continues() {
        let db = temp_db("midlimit", "");
        let session = open_session(&record(&db, false), None, None).unwrap();
        let events = run(
            &*session,
            "SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3; SELECT 'next';",
            RunOptions { limit: 2, max_rows: 10 },
        );
        assert!(events.contains(&RunEvent::ResultEnd { result_index: 0, row_count: 2, more: false }));
        assert_eq!(rows_of(&events, 1), vec![vec![Cell::Text("next".into())]]);
    }

    #[test]
    fn interrupt_stops_a_query_that_would_run_forever() {
        let db = temp_db("interrupt", "");
        let session = open_session(&record(&db, false), None, None).unwrap();
        let interrupter = session.interrupter();
        let (sink, rx) = sink();
        session
            .run(
                "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c;".into(),
                OPTIONS,
                sink,
            )
            .unwrap();
        thread::sleep(Duration::from_millis(300));
        interrupter.interrupt();
        let events = collect(rx);
        assert_eq!(done(&events), (false, true));
        assert!(errors(&events).is_empty());
        // The session still works afterward.
        assert_eq!(done(&run(&*session, "SELECT 1;", OPTIONS)), (false, false));
    }

    #[test]
    fn read_only_refuses_writes() {
        let db = temp_db("readonly", "CREATE TABLE t (a);");
        let session = open_session(&record(&db, true), None, None).unwrap();
        assert!(session.info().read_only_enforced);
        let errs = errors(&run(&*session, "INSERT INTO t VALUES (1);", OPTIONS));
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].1.as_deref(), Some("SQLITE_READONLY"));
    }

    #[test]
    fn reports_an_open_transaction() {
        let db = temp_db("tx", "CREATE TABLE t (a);");
        let session = open_session(&record(&db, false), None, None).unwrap();
        assert_eq!(done(&run(&*session, "BEGIN; INSERT INTO t VALUES (1);", OPTIONS)), (true, false));
        assert!(session.in_transaction());
        assert!(session.info().in_transaction);
        assert_eq!(done(&run(&*session, "COMMIT;", OPTIONS)), (false, false));
    }

    #[test]
    fn an_error_offset_points_into_the_second_statement() {
        let db = temp_db("offset", "");
        let session = open_session(&record(&db, false), None, None).unwrap();
        // The é makes byte and UTF-16 offsets differ.
        let script = "SELECT 'é';\nSELECT missing_column FROM (SELECT 1 AS a);";
        let events = run(&*session, script, OPTIONS);
        let errs = errors(&events);
        assert_eq!(errs.len(), 1, "{events:?}");
        let offset = errs[0].2.expect(&format!("an offset in {errs:?}"));
        let utf16: Vec<u16> = script.encode_utf16().collect();
        assert_eq!(String::from_utf16(&utf16[offset..]).unwrap(), "missing_column FROM (SELECT 1 AS a);");

        let syntax = "SELECT 1;\nSELECT 2 FROM WHERE;";
        let errs = errors(&run(&*session, syntax, OPTIONS));
        assert_eq!(errs[0].2, syntax.find("WHERE"));
        assert_eq!(errs[0].1.as_deref(), Some("SQLITE_ERROR"));
    }

    #[test]
    fn a_missing_file_is_not_created() {
        let db = temp_db("missing", "");
        let mut rec = record(&db, false);
        rec.path = Some(format!("{}.nope", db.0.display()));
        assert!(open_session(&rec, None, None).is_err());
        assert!(!Path::new(rec.path.as_deref().unwrap()).exists());
    }

    fn names(nodes: &[SchemaNode]) -> Vec<(&str, SchemaKind)> {
        nodes.iter().map(|n| (n.name.as_str(), n.kind)).collect()
    }

    fn path(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn schema_lists_folders_objects_columns_and_attached_databases() {
        let db = temp_db(
            "schema",
            "CREATE TABLE t (a INTEGER NOT NULL, b TEXT, c, PRIMARY KEY (a, b));
             CREATE INDEX t_c ON t (c, b);
             CREATE VIEW v AS SELECT a, c FROM t;",
        );
        let other = temp_db("schema-other", "CREATE TABLE u (x REAL);");
        let session = open_session(&record(&db, false), None, None).unwrap();
        let attach = format!("ATTACH DATABASE '{}' AS other;", other.0.display());
        assert!(errors(&run(&*session, &attach, OPTIONS)).is_empty());

        let root = session.schema(&[]).unwrap();
        assert_eq!(
            names(&root),
            vec![
                ("Tables", SchemaKind::Folder),
                ("Views", SchemaKind::Folder),
                ("Indexes", SchemaKind::Folder),
                ("other", SchemaKind::Database),
            ]
        );
        assert!(root.iter().all(|n| n.expandable));

        let tables = session.schema(&path(&["Tables"])).unwrap();
        assert_eq!(names(&tables), vec![("t", SchemaKind::Table)]);
        assert_eq!(tables[0].path, path(&["Tables", "t"]));

        let columns = session.schema(&tables[0].path).unwrap();
        let summary: Vec<_> = columns
            .iter()
            .map(|c| (c.name.as_str(), c.detail.as_deref(), c.primary_key, c.nullable, c.expandable))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("a", Some("INTEGER"), true, Some(false), false),
                ("b", Some("TEXT"), true, Some(true), false),
                ("c", None, false, Some(true), false),
            ]
        );
        assert_eq!(columns[0].path, path(&["Tables", "t", "a"]));

        let indexes = session.schema(&path(&["Indexes"])).unwrap();
        let summary: Vec<_> = indexes.iter().map(|i| (i.name.as_str(), i.detail.as_deref())).collect();
        assert_eq!(summary, vec![("sqlite_autoindex_t_1", Some("a, b")), ("t_c", Some("c, b"))]);
        assert!(indexes.iter().all(|i| i.kind == SchemaKind::Index && !i.expandable));

        let views = session.schema(&path(&["Views"])).unwrap();
        assert_eq!(names(&views), vec![("v", SchemaKind::View)]);
        assert_eq!(names(&session.schema(&path(&["Views", "v"])).unwrap()), vec![
            ("a", SchemaKind::Column),
            ("c", SchemaKind::Column)
        ]);

        let attached = session.schema(&path(&["other"])).unwrap();
        assert_eq!(attached[0].path, path(&["other", "Tables"]));
        let other_tables = session.schema(&path(&["other", "Tables"])).unwrap();
        assert_eq!(names(&other_tables), vec![("u", SchemaKind::Table)]);
        let other_columns = session.schema(&other_tables[0].path).unwrap();
        assert_eq!(other_columns[0].detail.as_deref(), Some("REAL"));

        assert!(session.schema(&path(&["Tables", "t", "a", "deeper"])).is_err());
        assert!(session.switch_database("other").is_err());
    }

    #[test]
    fn schema_is_answered_while_a_cursor_stays_open() {
        let db = temp_db("schema-cursor", "CREATE TABLE t (a);");
        let session = open_session(&record(&db, false), None, None).unwrap();
        let sql = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 50) SELECT x FROM c;";
        let events = run(&*session, sql, RunOptions { limit: 10, max_rows: 100 });
        assert!(events.contains(&RunEvent::ResultEnd { result_index: 0, row_count: 10, more: true }));
        assert_eq!(names(&session.schema(&path(&["Tables"])).unwrap()), vec![("t", SchemaKind::Table)]);
        let (sink, rx) = sink();
        session.fetch_more(0, 100, sink).unwrap();
        assert_eq!(rows_of(&collect(rx), 0).len(), 40);
    }

    #[test]
    fn result_snapshot_restores_cut_values_whole() {
        let db = temp_db("snapshot", "");
        let session = open_session(&record(&db, false), None, None).unwrap();
        let events = run(
            &*session,
            "SELECT printf('%.70000c', 'x') AS long, zeroblob(300) AS big, x'01ff' AS small,
                    NULL AS empty, 2.5 AS num, 9007199254740993 AS huge;",
            OPTIONS,
        );
        assert!(errors(&events).is_empty(), "{:?}", errors(&events));
        assert!(matches!(rows_of(&events, 0)[0][0], Cell::Cut(_)));
        let snapshot = session.result_snapshot(0).unwrap();
        let names: Vec<_> = snapshot.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["long", "big", "small", "empty", "num", "huge"]);
        let row = &snapshot.rows[0];
        assert_eq!(row[0], FullCell::Text("x".repeat(70_000)));
        assert_eq!(row[1], FullCell::Binary(vec![0; 300]));
        assert_eq!(row[2], FullCell::Binary(vec![0x01, 0xff]));
        assert_eq!(row[3], FullCell::Null);
        assert_eq!(row[4], FullCell::Number(2.5));
        assert_eq!(row[5], FullCell::Text("9007199254740993".into()));
        assert!(session.result_snapshot(1).is_none());
    }

    const COUNTING: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 5000)
         SELECT x, CASE WHEN x = 3000 THEN printf('%.70000c', 'y') ELSE 'r' END AS t FROM c;";

    type Drained = Arc<Mutex<Vec<Vec<FullCell>>>>;

    /// A row sink that records every row it is handed.
    fn recording() -> (RowSink, Drained) {
        let drained: Drained = Arc::new(Mutex::new(Vec::new()));
        let seen = drained.clone();
        (
            Box::new(move |row| {
                seen.lock().unwrap().push(row);
                Ok(())
            }),
            drained,
        )
    }

    const NOT_OPEN: &str = "Result 1 is no longer open; run the query again.";

    #[test]
    fn drain_hands_over_the_rest_whole_without_keeping_or_streaming_them() {
        let db = temp_db("drain", "");
        let session = open_session(&record(&db, false), None, None).unwrap();
        let events = run(&*session, COUNTING, RunOptions { limit: 100, max_rows: 1000 });
        assert!(events.contains(&RunEvent::ResultEnd { result_index: 0, row_count: 100, more: true }));

        let (rows, drained) = recording();
        let (events_sink, rx) = sink();
        session.drain(0, rows, events_sink).unwrap();
        let events = collect(rx);
        assert_eq!(done(&events), (false, false));
        assert_eq!(events.len(), 1, "only done: {events:?}");

        let drained = drained.lock().unwrap();
        assert_eq!(drained.len(), 4900);
        for (i, row) in drained.iter().enumerate() {
            assert_eq!(row[0], FullCell::Number((i + 101) as f64));
            let expected = if i + 101 == 3000 { "y".repeat(70_000) } else { "r".into() };
            assert_eq!(row[1], FullCell::Text(expected), "row {}", i + 101);
        }
        // The kept rows are untouched.
        assert_eq!(session.result_snapshot(0).unwrap().rows.len(), 100);

        // The drain closed the cursor.
        let (events_sink, rx) = sink();
        session.fetch_more(0, 100, events_sink).unwrap();
        assert_eq!(errors(&collect(rx))[0].0, NOT_OPEN);
        let (rows, again) = recording();
        let (events_sink, rx) = sink();
        session.drain(0, rows, events_sink).unwrap();
        assert_eq!(errors(&collect(rx))[0].0, NOT_OPEN);
        assert!(again.lock().unwrap().is_empty());
        // The session still runs queries.
        assert_eq!(done(&run(&*session, "SELECT 1;", OPTIONS)), (false, false));
    }

    #[test]
    fn drain_without_an_open_cursor_answers_no_longer_open() {
        let db = temp_db("drain-none", "");
        let session = open_session(&record(&db, false), None, None).unwrap();
        run(&*session, "SELECT 1;", OPTIONS);
        let (rows, drained) = recording();
        let (events_sink, rx) = sink();
        session.drain(0, rows, events_sink).unwrap();
        let events = collect(rx);
        assert_eq!(errors(&events)[0].0, NOT_OPEN);
        assert_eq!(done(&events), (false, false));
        assert!(drained.lock().unwrap().is_empty());
    }

    #[test]
    fn drain_of_another_result_leaves_the_open_cursor_alone() {
        let db = temp_db("drain-other", "");
        let session = open_session(&record(&db, false), None, None).unwrap();
        run(&*session, COUNTING, RunOptions { limit: 100, max_rows: 1000 });
        let (rows, _) = recording();
        let (events_sink, rx) = sink();
        session.drain(3, rows, events_sink).unwrap();
        assert_eq!(errors(&collect(rx))[0].0, "Result 4 is no longer open; run the query again.");
        let (events_sink, rx) = sink();
        session.fetch_more(0, 10, events_sink).unwrap();
        assert_eq!(rows_of(&collect(rx), 0).len(), 10);
    }

    #[test]
    fn drain_stops_cancelled_on_an_interrupt() {
        let db = temp_db("drain-interrupt", "");
        let session = open_session(&record(&db, false), None, None).unwrap();
        run(&*session, COUNTING, RunOptions { limit: 100, max_rows: 1000 });

        let (first_tx, first_rx) = mpsc::channel();
        let count = Arc::new(Mutex::new(0usize));
        let counted = count.clone();
        let rows: RowSink = Box::new(move |_| {
            let mut n = counted.lock().unwrap();
            *n += 1;
            if *n == 1 {
                let _ = first_tx.send(());
                // Gives the other thread time to interrupt before the next step.
                thread::sleep(Duration::from_millis(300));
            }
            Ok(())
        });
        let (events_sink, rx) = sink();
        session.drain(0, rows, events_sink).unwrap();
        first_rx.recv_timeout(Duration::from_secs(20)).expect("the drain started");
        session.interrupter().interrupt();
        let events = collect(rx);
        assert_eq!(done(&events), (false, true));
        assert!(errors(&events).is_empty(), "{events:?}");
        assert!(*count.lock().unwrap() < 4900);
    }

    #[test]
    fn drain_stops_with_an_error_when_the_row_sink_fails() {
        let db = temp_db("drain-sink", "");
        let session = open_session(&record(&db, false), None, None).unwrap();
        run(&*session, COUNTING, RunOptions { limit: 100, max_rows: 1000 });
        let count = Arc::new(Mutex::new(0usize));
        let counted = count.clone();
        let rows: RowSink = Box::new(move |_| {
            let mut n = counted.lock().unwrap();
            *n += 1;
            if *n == 10 { Err("No space left on device.".into()) } else { Ok(()) }
        });
        let (events_sink, rx) = sink();
        session.drain(0, rows, events_sink).unwrap();
        let events = collect(rx);
        assert_eq!(errors(&events), vec![("No space left on device.".to_string(), None, None)]);
        assert_eq!(done(&events), (false, false));
        assert_eq!(*count.lock().unwrap(), 10);
        // The cursor is closed after a failed drain too.
        let (events_sink, rx) = sink();
        session.fetch_more(0, 10, events_sink).unwrap();
        assert_eq!(errors(&collect(rx))[0].0, NOT_OPEN);
    }

    #[test]
    fn drain_refuses_when_the_cursor_read_past_the_kept_rows() {
        let db = temp_db("drain-refuse", "");
        let session = open_session(&record(&db, false), None, None).unwrap();
        run(&*session, COUNTING, RunOptions { limit: 100, max_rows: 150 });
        let (events_sink, rx) = sink();
        session.fetch_more(0, 100, events_sink).unwrap();
        assert!(collect(rx).contains(&RunEvent::ResultEnd { result_index: 0, row_count: 200, more: true }));

        let (rows, drained) = recording();
        let (events_sink, rx) = sink();
        session.drain(0, rows, events_sink).unwrap();
        let events = collect(rx);
        assert_eq!(
            errors(&events),
            vec![(
                "Rows past database.maxRows were not kept; run the query again to save all rows.".to_string(),
                None,
                None
            )]
        );
        assert_eq!(done(&events), (false, false));
        assert!(drained.lock().unwrap().is_empty());
        // The refusal closes the cursor.
        let (events_sink, rx) = sink();
        session.fetch_more(0, 10, events_sink).unwrap();
        assert_eq!(errors(&collect(rx))[0].0, NOT_OPEN);
    }

    #[test]
    fn other_engines_are_not_supported_yet() {
        let db = temp_db("engine", "");
        let mut rec = record(&db, false);
        rec.engine = Engine::Mysql;
        rec.host = Some("localhost".into());
        assert!(open_session(&rec, None, None).err().unwrap().contains("not supported yet"));
    }
}
