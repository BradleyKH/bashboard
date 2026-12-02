//! The state behind the Database pane's commands (docs/design/database.md section 3.36): one
//! session per pane, the runs that can still be cancelled, continued, or exported, and the
//! passwords the user typed but did not save. It takes no `AppHandle`, so its logic is tested
//! directly.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::super::export::{self, ExportFormat, ExportWriter};
use super::super::{
    open_session, token, CellValue, ConnectionRecord, Credential, Engine, EventSink, FullCell, Interrupter,
    RowSink, RunEvent, RunOptions, Secret, Session, SessionInfo,
};
use super::auth::{self, AuthSource, OpenError, TokenRunner};
use super::metadata::Metadata;
use crate::lock::LockExt;

/// Sends one event to the page. The commands wrap the run's `Channel` in one.
pub type Emit = Arc<dyn Fn(RunEvent) + Send + Sync>;

pub(super) type Opener = Box<
    dyn Fn(&ConnectionRecord, Option<Credential>, Option<String>) -> Result<Box<dyn Session>, String>
        + Send
        + Sync,
>;

/// The least time between two `db_export_all` progress reports.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

/// What the page sees after a SQL Server run ends cancelled, by the user or a timeout.
pub const SQLSERVER_CANCEL_MESSAGE: &str = "SQL Server has no way to stop a running query, so \
    cancelling closed the connection: its temp tables, SET options, and any open transaction are \
    gone. The next run reconnects.";

pub(super) struct PaneSession {
    pub(super) session: Arc<dyn Session>,
    pub(super) record: ConnectionRecord,
    pub(super) auth: AuthSource,
    /// The database chosen in the pane, overriding the record's.
    pub(super) database: Option<String>,
    /// Set when `run` failed on this session, so the next run reopens it first.
    pub(super) dropped: bool,
}

struct RunEntry {
    pane_id: String,
    interrupter: Arc<dyn Interrupter>,
    emit: Emit,
}

#[derive(Default)]
pub(super) struct Inner {
    pub(super) panes: HashMap<String, PaneSession>,
    runs: HashMap<String, RunEntry>,
    /// Passwords typed on connect, by connection id, until the app quits.
    pub(super) passwords: HashMap<String, Arc<Secret>>,
}

pub struct DatabaseState {
    pub(super) inner: Mutex<Inner>,
    next_run: AtomicU64,
    activity: Activity,
    open: Opener,
    run_token: TokenRunner,
    pub(super) metadata: Metadata,
}

impl Default for DatabaseState {
    fn default() -> Self {
        Self::with_parts(Box::new(open_session), Box::new(|argv| token::run_token_command(argv)))
    }
}

impl DatabaseState {
    pub(super) fn with_parts(open: Opener, run_token: TokenRunner) -> Self {
        DatabaseState {
            inner: Mutex::new(Inner::default()),
            next_run: AtomicU64::new(1),
            activity: Activity::default(),
            open,
            run_token,
            metadata: Metadata::default(),
        }
    }

    /// Opens the pane's session, closing any it already had (a reloaded page reuses pane ids).
    /// `database` overrides the record's. Fails with `NEEDS_PASSWORD` when password auth has no
    /// password, and with `AUTH_FAILED_PREFIX` when the server rejects it.
    pub fn connect(
        &self,
        pane_id: &str,
        record: ConnectionRecord,
        password: Option<Secret>,
        database: Option<String>,
        stored: impl FnOnce(&str) -> Option<String>,
    ) -> Result<SessionInfo, String> {
        self.disconnect(pane_id);
        let typed = password.is_some();
        let auth = auth::resolve(&record, password, || self.remembered(&record.id), stored)?;
        let database = database.filter(|d| !d.trim().is_empty());
        let session = self.open_with(&record, &auth, database.clone()).map_err(OpenError::for_connect)?;
        let info = session.info();
        let mut inner = self.inner.lock_or_recover();
        if let (true, AuthSource::Password(p)) = (typed, &auth) {
            inner.passwords.insert(record.id.clone(), p.clone());
        }
        inner.panes.insert(
            pane_id.to_string(),
            PaneSession { session: Arc::from(session), record, auth, database, dropped: false },
        );
        Ok(info)
    }

    pub fn disconnect(&self, pane_id: &str) {
        let pane = {
            let mut inner = self.inner.lock_or_recover();
            inner.runs.retain(|_, run| run.pane_id != pane_id);
            inner.panes.remove(pane_id)
        };
        if let Some(pane) = pane {
            pane.session.close();
        }
    }

    /// Starts a run and returns its id. A session that failed is reopened once first, unless it
    /// had a transaction open, whose loss is reported instead.
    pub fn run(
        &self,
        pane_id: &str,
        sql: String,
        options: RunOptions,
        timeout: Option<Duration>,
        emit: Emit,
    ) -> Result<String, String> {
        let emit = match self.pane_engine(pane_id)? {
            Engine::Sqlserver => sqlserver_cancel_notice(emit),
            _ => emit,
        };
        let mut reopened = false;
        loop {
            let (mut session, dropped) = self.pane_session(pane_id)?;
            if dropped {
                if reopened {
                    return Err("The database connection was lost.".into());
                }
                session = self.reopen(pane_id, None)?;
                reopened = true;
            }
            let interrupter = session.interrupter();
            let sink = self.activity.track(pane_id, watched_sink(emit.clone(), interrupter.clone(), timeout));
            match session.run(sql.clone(), options, sink) {
                Ok(()) => {
                    let run_id = format!("run-{}", self.next_run.fetch_add(1, Ordering::SeqCst));
                    let mut inner = self.inner.lock_or_recover();
                    // A run replaces the pane's kept results, so its earlier runs have nothing
                    // left to fetch or export.
                    inner.runs.retain(|_, run| run.pane_id != pane_id);
                    inner.runs.insert(
                        run_id.clone(),
                        RunEntry { pane_id: pane_id.to_string(), interrupter, emit },
                    );
                    return Ok(run_id);
                }
                Err(error) => {
                    self.mark_dropped(pane_id, &session);
                    if session.in_transaction() {
                        return Err("The database connection was lost with a transaction open, so \
                                    its uncommitted work is gone. The next run reconnects."
                            .into());
                    }
                    if reopened {
                        return Err(error);
                    }
                }
            }
        }
    }

    /// Interrupts a run. An unknown id is a run already replaced or closed, so it is not an error.
    pub fn cancel(&self, run_id: &str) {
        let interrupter = self.inner.lock_or_recover().runs.get(run_id).map(|r| r.interrupter.clone());
        if let Some(interrupter) = interrupter {
            interrupter.interrupt();
        }
    }

    /// Continues a result set of a run, streaming to that run's channel.
    pub fn fetch_more(
        &self,
        run_id: &str,
        result_index: usize,
        limit: usize,
        timeout: Option<Duration>,
    ) -> Result<(), String> {
        let (pane_id, emit) = {
            let inner = self.inner.lock_or_recover();
            let run = inner.runs.get(run_id).ok_or("That result is no longer available.")?;
            (run.pane_id.clone(), run.emit.clone())
        };
        let (session, _) = self.pane_session(&pane_id)?;
        let sink = self.activity.track(&pane_id, watched_sink(emit, session.interrupter(), timeout));
        session.fetch_more(result_index, limit, sink).inspect_err(|_| {
            self.mark_dropped(&pane_id, &session);
        })
    }

    pub fn cell(&self, pane_id: &str, result_index: usize, row: usize, col: usize) -> Result<CellValue, String> {
        let (session, _) = self.pane_session(pane_id)?;
        session
            .cell_value(result_index, row, col)
            .ok_or_else(|| "That value is no longer kept; run the query again to see it.".into())
    }

    /// One result of a run as export text, with its row count. `table` names an `INSERT`
    /// target (`result` when absent).
    pub fn export(
        &self,
        run_id: &str,
        result_index: usize,
        format: ExportFormat,
        table: Option<&str>,
    ) -> Result<(String, usize), String> {
        let gone = || "That result is no longer kept; run the query again to export it.".to_string();
        let (session, engine) = {
            let inner = self.inner.lock_or_recover();
            let run = inner.runs.get(run_id).ok_or_else(gone)?;
            let pane = inner.panes.get(&run.pane_id).ok_or_else(gone)?;
            (pane.session.clone(), pane.record.engine)
        };
        let snapshot = session.result_snapshot(result_index).ok_or_else(gone)?;
        let text = export::format(&snapshot, format, engine, table.unwrap_or_default());
        Ok((text, snapshot.rows.len()))
    }

    /// Saves a whole result of the pane's current run to `target`: its kept rows, then the rest of
    /// its open cursor through `Session::drain`, written to `<target>.partial` and renamed over
    /// `target` on success, the partial file deleted otherwise. Blocks until the drain ends,
    /// holding no lock; `progress` gets the rows written so far at most every 250 ms. Returns the
    /// rows written and whether `db_cancel` stopped it (which leaves no file).
    pub fn export_all(
        &self,
        run_id: &str,
        result_index: usize,
        format: ExportFormat,
        table: Option<&str>,
        target: &Path,
        progress: impl Fn(usize) + Send + 'static,
    ) -> Result<(usize, bool), String> {
        let gone = || "That result is no longer kept; run the query again to export it.".to_string();
        let (pane_id, session, engine, forward) = {
            let inner = self.inner.lock_or_recover();
            let run = inner.runs.get(run_id).ok_or_else(gone)?;
            let pane = inner.panes.get(&run.pane_id).ok_or_else(gone)?;
            (run.pane_id.clone(), pane.session.clone(), pane.record.engine, run.emit.clone())
        };
        let _in_flight = self
            .activity
            .enter_alone(&pane_id)
            .ok_or("Wait for the running query or export to finish, then save all rows.")?;
        let snapshot = session.result_snapshot(result_index).ok_or_else(gone)?;
        let partial = crate::atomic_file::with_suffix(target, ".partial");
        let file = File::create(&partial).map_err(|e| format!("Could not write {}: {e}", partial.display()))?;
        let table = table.unwrap_or_default();
        let writer = ExportWriter::new(BufWriter::new(file), format, engine, table, &snapshot.columns);
        let drain = Drain { session: &session, result_index, engine, forward, partial: &partial };
        let outcome = drain.run(writer, &snapshot.rows, Box::new(progress));
        if matches!(outcome, Err(DrainError::Failed(_))) {
            self.mark_dropped(&pane_id, &session);
        }
        match outcome {
            Ok((rows, false)) => match std::fs::rename(&partial, target) {
                Ok(()) => Ok((rows, false)),
                Err(e) => {
                    let _ = std::fs::remove_file(&partial);
                    Err(format!("Could not write {}: {e}", target.display()))
                }
            },
            Ok((rows, true)) => {
                let _ = std::fs::remove_file(&partial);
                Ok((rows, true))
            }
            Err(DrainError::Reported(e)) | Err(DrainError::Failed(e)) => {
                let _ = std::fs::remove_file(&partial);
                Err(e)
            }
        }
    }

    /// Moves a pane to another database on the same server. SQL Server and MySQL run `USE` on the
    /// session, so its temp tables and settings stay, and reconnect only when that session cannot
    /// run it; Postgres cannot switch a session, so it reconnects with the database as the override.
    pub fn use_database(&self, pane_id: &str, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Choose a database.".into());
        }
        let (session, engine) = {
            let inner = self.inner.lock_or_recover();
            let pane = inner.panes.get(pane_id).ok_or("This pane is not connected.")?;
            (pane.session.clone(), pane.record.engine)
        };
        match engine {
            Engine::Postgres => {
                if session.in_transaction() {
                    return Err("Commit or roll back the open transaction before changing the database.".into());
                }
                self.reopen(pane_id, Some(name.to_string())).map(|_| ())
            }
            Engine::Sqlserver | Engine::Mysql => match session.switch_database(name) {
                Ok(()) => {
                    if let Some(pane) = self.inner.lock_or_recover().panes.get_mut(pane_id) {
                        pane.database = Some(name.to_string());
                    }
                    Ok(())
                }
                // A closed session (after a cancel) cannot run `USE`, so open one in that
                // database instead. A live transaction is never traded for a reconnect, and a
                // reconnect that also fails reports the `USE` error, the more direct of the two.
                Err(error) if !session.in_transaction() => {
                    self.reopen(pane_id, Some(name.to_string())).map(|_| ()).map_err(|_| error)
                }
                Err(error) => Err(error),
            },
            Engine::Sqlite => session.switch_database(name),
        }
    }

    /// Drops a typed password, as when the user clears or replaces the connection's password.
    pub fn forget_password(&self, connection_id: &str) {
        self.inner.lock_or_recover().passwords.remove(connection_id);
    }

    /// Holds a password for the session, as one typed on connect would be (a proposal's password
    /// for Test, or one the user chose not to save).
    pub fn remember_password(&self, connection_id: &str, password: Arc<Secret>) {
        self.inner.lock_or_recover().passwords.insert(connection_id.to_string(), password);
    }

    /// Forgets `password` under `connection_id` only if it is still the one held there, so
    /// dropping a proposal's copy never clobbers a password the user typed since.
    pub fn forget_remembered(&self, connection_id: &str, password: &Arc<Secret>) {
        let mut inner = self.inner.lock_or_recover();
        if inner.passwords.get(connection_id).is_some_and(|held| Arc::ptr_eq(held, password)) {
            inner.passwords.remove(connection_id);
        }
    }

    pub(super) fn remembered(&self, connection_id: &str) -> Option<Arc<Secret>> {
        self.inner.lock_or_recover().passwords.get(connection_id).cloned()
    }

    /// Opens a session with `auth`'s credential. A password the server rejects is forgotten, so
    /// the next connect asks rather than retrying it.
    pub(super) fn open_with(
        &self,
        record: &ConnectionRecord,
        auth: &AuthSource,
        database: Option<String>,
    ) -> Result<Box<dyn Session>, OpenError> {
        let (credential, secret) = auth.credential(record.engine, &self.run_token).map_err(OpenError::Other)?;
        (self.open)(record, credential, database).map_err(|e| {
            let e = auth::scrub(e, secret.as_ref());
            if matches!(auth, AuthSource::Password(_)) && auth::is_auth_failure(record.engine, &e) {
                self.forget_password(&record.id);
                OpenError::AuthFailed(e)
            } else {
                OpenError::Other(e)
            }
        })
    }

    /// The pane's connection id and current database (its override, else the record's), for
    /// the query history. None when the pane is not connected.
    pub fn history_target(&self, pane_id: &str) -> Option<(String, Option<String>)> {
        let inner = self.inner.lock_or_recover();
        let pane = inner.panes.get(pane_id)?;
        Some((pane.record.id.clone(), pane.database.clone().or_else(|| pane.record.database.clone())))
    }

    fn pane_engine(&self, pane_id: &str) -> Result<Engine, String> {
        let inner = self.inner.lock_or_recover();
        Ok(inner.panes.get(pane_id).ok_or("This pane is not connected.")?.record.engine)
    }

    fn pane_session(&self, pane_id: &str) -> Result<(Arc<dyn Session>, bool), String> {
        let inner = self.inner.lock_or_recover();
        let pane = inner.panes.get(pane_id).ok_or("This pane is not connected.")?;
        Ok((pane.session.clone(), pane.dropped))
    }

    fn mark_dropped(&self, pane_id: &str, session: &Arc<dyn Session>) {
        let mut inner = self.inner.lock_or_recover();
        if let Some(pane) = inner.panes.get_mut(pane_id) {
            if Arc::ptr_eq(&pane.session, session) {
                pane.dropped = true;
            }
        }
    }

    /// Opens the pane's connection again with its record and auth, in `database` when given
    /// (else the pane's current one), and replaces its session. The lock is not held while
    /// opening, since a network engine can take seconds; a failed open leaves the old session.
    fn reopen(&self, pane_id: &str, database: Option<String>) -> Result<Arc<dyn Session>, String> {
        let (record, auth, current) = {
            let inner = self.inner.lock_or_recover();
            let pane = inner.panes.get(pane_id).ok_or("This pane is not connected.")?;
            (pane.record.clone(), pane.auth.clone(), pane.database.clone())
        };
        let switching = database.is_some();
        let database = database.or(current);
        let session: Arc<dyn Session> = Arc::from(
            self.open_with(&record, &auth, database.clone())
                .map_err(|e| format!("Could not reconnect: {}", e.message()))?,
        );
        let old = {
            let mut inner = self.inner.lock_or_recover();
            if switching {
                // The old session's results go with it.
                inner.runs.retain(|_, run| run.pane_id != pane_id);
            }
            let pane = inner.panes.get_mut(pane_id).ok_or("This pane is not connected.")?;
            pane.dropped = false;
            pane.database = database;
            std::mem::replace(&mut pane.session, session.clone())
        };
        old.close();
        Ok(session)
    }
}

/// Puts `SQLSERVER_CANCEL_MESSAGE` before the `done` of a cancelled run, since a SQL Server
/// cancel closes the connection (sqlserver.rs).
pub(super) fn sqlserver_cancel_notice(emit: Emit) -> Emit {
    Arc::new(move |event| {
        if matches!(event, RunEvent::Done { cancelled: true, .. }) {
            emit(RunEvent::Message { text: SQLSERVER_CANCEL_MESSAGE.into() });
        }
        emit(event);
    })
}

/// Wraps a run's emitter as an engine sink and, with a timeout, interrupts the run when `done`
/// has not arrived in time. The timeout's message and the events share a lock, so the message
/// can only come before `done`.
fn watched_sink(emit: Emit, interrupter: Arc<dyn Interrupter>, timeout: Option<Duration>) -> EventSink {
    let Some(timeout) = timeout else {
        return Box::new(move |event| emit(event));
    };
    let finished = Arc::new(Mutex::new(false));
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let timer_finished = finished.clone();
    let timer_emit = emit.clone();
    let spawned = thread::Builder::new().name("db-timeout".into()).spawn(move || {
        // A message or a dropped sink (the run never started, or the session closed) ends the watch.
        if let Err(RecvTimeoutError::Timeout) = done_rx.recv_timeout(timeout) {
            let finished = timer_finished.lock_or_recover();
            if !*finished {
                timer_emit(RunEvent::Message {
                    text: format!(
                        "The query timed out after {} seconds (database.queryTimeoutSeconds).",
                        timeout.as_secs()
                    ),
                });
                interrupter.interrupt();
            }
        }
    });
    if spawned.is_err() {
        return Box::new(move |event| emit(event));
    }
    Box::new(move |event| {
        let mut finished = finished.lock_or_recover();
        let done = matches!(event, RunEvent::Done { .. });
        emit(event);
        if done {
            *finished = true;
            let _ = done_tx.send(());
        }
    })
}

/// Counts each pane's runs, fetches, and exports in flight, so `export_all` can refuse to start
/// beside one: a drain queued behind a fetch would miss the rows that fetch keeps.
#[derive(Default, Clone)]
struct Activity(Arc<Mutex<HashMap<String, usize>>>);

impl Activity {
    fn enter(&self, pane_id: &str) -> InFlight {
        *self.0.lock_or_recover().entry(pane_id.to_string()).or_insert(0) += 1;
        InFlight { activity: self.clone(), pane_id: pane_id.to_string() }
    }

    /// Enters only when nothing else of the pane is in flight.
    fn enter_alone(&self, pane_id: &str) -> Option<InFlight> {
        let mut counts = self.0.lock_or_recover();
        if counts.get(pane_id).is_some_and(|&n| n > 0) {
            return None;
        }
        counts.insert(pane_id.to_string(), 1);
        Some(InFlight { activity: self.clone(), pane_id: pane_id.to_string() })
    }

    /// Wraps a run's or fetch's sink so the pane counts as busy until its `done`. A sink dropped
    /// without one (the session closed, or `run` refused the work) ends it too.
    fn track(&self, pane_id: &str, mut sink: EventSink) -> EventSink {
        let mut in_flight = Some(self.enter(pane_id));
        Box::new(move |event| {
            // Released before `done` reaches the page, so an export it starts on seeing `done`
            // is never refused.
            if matches!(event, RunEvent::Done { .. }) {
                in_flight.take();
            }
            sink(event);
        })
    }
}

struct InFlight {
    activity: Activity,
    pane_id: String,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut counts = self.activity.0.lock_or_recover();
        if let Some(n) = counts.get_mut(&self.pane_id) {
            *n -= 1;
            if *n == 0 {
                counts.remove(&self.pane_id);
            }
        }
    }
}

enum DrainError {
    /// An `error` event from the drain, or a write that failed before it started.
    Reported(String),
    /// The session could not take the drain or ended it without `done`.
    Failed(String),
}

/// One `export_all` drain: the session and result it reads, and the partial file it writes.
struct Drain<'a> {
    session: &'a Arc<dyn Session>,
    result_index: usize,
    engine: Engine,
    /// The run's emitter, which gets the drain's `message` events (the SQL Server cancel notice).
    forward: Emit,
    partial: &'a Path,
}

type Writer = ExportWriter<BufWriter<File>>;

impl Drain<'_> {
    /// Writes `kept`, drains the rest through `writer`, and finishes the file. Returns the rows
    /// written and whether the drain was cancelled.
    fn run(
        &self,
        mut writer: Writer,
        kept: &[Vec<FullCell>],
        progress: Box<dyn Fn(usize) + Send>,
    ) -> Result<(usize, bool), DrainError> {
        let path = self.partial.display().to_string();
        let write_error = |e: std::io::Error| DrainError::Reported(format!("Could not write {path}: {e}"));
        for row in kept {
            writer.row(row).map_err(write_error)?;
        }
        // The engine owns the row sink and may drop it late, so the writer is shared to be
        // finished here once `done` arrives.
        let shared = Arc::new(Mutex::new(Some(writer)));
        let written = Arc::new(AtomicUsize::new(kept.len()));
        let rows: RowSink = {
            let (shared, written, path) = (shared.clone(), written.clone(), path.clone());
            let mut reported: Option<Instant> = None;
            Box::new(move |row| {
                {
                    let mut writer = shared.lock_or_recover();
                    let writer = writer.as_mut().ok_or("The export already ended.")?;
                    writer.row(&row).map_err(|e| format!("Could not write {path}: {e}"))?;
                }
                let n = written.fetch_add(1, Ordering::SeqCst) + 1;
                if reported.is_none_or(|at| at.elapsed() >= PROGRESS_EVERY) {
                    reported = Some(Instant::now());
                    progress(n);
                }
                Ok(())
            })
        };
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let mut emit: Emit = Arc::new(move |event| {
            let _ = tx.lock_or_recover().send(event);
        });
        if self.engine == Engine::Sqlserver {
            emit = sqlserver_cancel_notice(emit);
        }
        // No query timeout: database.queryTimeoutSeconds does not apply to a drain.
        self.session.drain(self.result_index, rows, Box::new(move |event| emit(event))).map_err(DrainError::Failed)?;
        let mut error = None;
        let cancelled = loop {
            match rx.recv() {
                Ok(RunEvent::Done { cancelled, .. }) => break cancelled,
                Ok(RunEvent::Error { message, .. }) => {
                    error.get_or_insert(message);
                }
                Ok(event @ RunEvent::Message { .. }) => (self.forward)(event),
                Ok(_) => {}
                Err(_) => return Err(DrainError::Failed("The database session is closed.".into())),
            }
        };
        let total = written.load(Ordering::SeqCst);
        if cancelled {
            return Ok((total, true));
        }
        if let Some(error) = error {
            return Err(DrainError::Reported(error));
        }
        let writer = shared
            .lock_or_recover()
            .take()
            .ok_or_else(|| DrainError::Reported("The export already ended.".into()))?;
        let mut out = writer.finish().map_err(write_error)?;
        out.flush().map_err(write_error)?;
        Ok((total, false))
    }
}
