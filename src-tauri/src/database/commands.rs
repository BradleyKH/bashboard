//! The Database pane's Tauri commands and the state behind them (docs/design/database.md section
//! 3.36): one session per pane, the runs that can still be cancelled or continued, and the
//! passwords the user typed but did not save. `DatabaseState` takes no `AppHandle`, so its logic
//! is tested directly; the commands only resolve records, settings, and the credential store.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};

use super::{
    open_session, Auth, CellValue, ConnectionRecord, EventSink, Interrupter, RunEvent, RunOptions,
    Session, SessionInfo,
};
use crate::credential_store;
use crate::lock::LockExt;
use crate::settings::{expand_env, SettingsState};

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

/// A password, wiped when dropped. It has no `Debug` so it cannot reach a log by accident.
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Self {
        Secret(value)
    }

    /// A copy for an engine that takes ownership. The copy is the engine's to drop.
    fn expose(&self) -> String {
        self.0.clone()
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        credential_store::wipe(std::mem::take(&mut self.0));
    }
}

/// Removes the password from an engine's error text, in case a driver echoes its connection
/// string.
fn scrub(error: String, password: Option<&Secret>) -> String {
    match password {
        Some(secret) if !secret.0.is_empty() && error.contains(&secret.0) => {
            error.replace(&secret.0, "********")
        }
        _ => error,
    }
}

/// Sends one event to the page. The commands wrap the run's `Channel` in one.
pub type Emit = Arc<dyn Fn(RunEvent) + Send + Sync>;

type Opener = Box<dyn Fn(&ConnectionRecord, Option<String>) -> Result<Box<dyn Session>, String> + Send + Sync>;

struct PaneSession {
    session: Arc<dyn Session>,
    record: ConnectionRecord,
    password: Option<Arc<Secret>>,
    /// Set when `run` failed on this session, so the next run reopens it first.
    dropped: bool,
}

struct RunEntry {
    pane_id: String,
    interrupter: Arc<dyn Interrupter>,
    emit: Emit,
}

#[derive(Default)]
struct Inner {
    panes: HashMap<String, PaneSession>,
    runs: HashMap<String, RunEntry>,
    /// Passwords typed on connect, by connection id, until the app quits.
    passwords: HashMap<String, Arc<Secret>>,
}

pub struct DatabaseState {
    inner: Mutex<Inner>,
    next_run: AtomicU64,
    open: Opener,
}

impl Default for DatabaseState {
    fn default() -> Self {
        Self::with_opener(Box::new(open_session))
    }
}

impl DatabaseState {
    fn with_opener(open: Opener) -> Self {
        DatabaseState { inner: Mutex::new(Inner::default()), next_run: AtomicU64::new(1), open }
    }

    /// Opens the pane's session, closing any it already had (a reloaded page reuses pane ids).
    /// The password comes from `password`, else the one typed earlier this run of the app, else
    /// `stored` (the credential store), and only for password authentication.
    pub fn connect(
        &self,
        pane_id: &str,
        record: ConnectionRecord,
        password: Option<Secret>,
        stored: impl FnOnce(&str) -> Option<String>,
    ) -> Result<SessionInfo, String> {
        self.disconnect(pane_id);
        let typed = password.is_some() && record.auth == Some(Auth::Password);
        let password = if record.auth == Some(Auth::Password) {
            match password {
                Some(p) => Some(Arc::new(p)),
                None => {
                    let remembered = self.inner.lock_or_recover().passwords.get(&record.id).cloned();
                    remembered.or_else(|| stored(&record.id).map(|p| Arc::new(Secret::new(p))))
                }
            }
        } else {
            password.map(Arc::new)
        };
        let session = (self.open)(&record, password.as_ref().map(|p| p.expose()))
            .map_err(|e| scrub(e, password.as_deref()))?;
        let info = session.info();
        let mut inner = self.inner.lock_or_recover();
        if typed {
            if let Some(p) = &password {
                inner.passwords.insert(record.id.clone(), p.clone());
            }
        }
        inner.panes.insert(
            pane_id.to_string(),
            PaneSession { session: Arc::from(session), record, password, dropped: false },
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
        let mut reopened = false;
        loop {
            let (mut session, dropped) = self.pane_session(pane_id)?;
            if dropped {
                if reopened {
                    return Err("The database connection was lost.".into());
                }
                session = self.reopen(pane_id)?;
                reopened = true;
            }
            let interrupter = session.interrupter();
            let sink = watched_sink(emit.clone(), interrupter.clone(), timeout);
            match session.run(sql.clone(), options, sink) {
                Ok(()) => {
                    let run_id = format!("run-{}", self.next_run.fetch_add(1, Ordering::SeqCst));
                    let mut inner = self.inner.lock_or_recover();
                    // A run replaces the pane's kept results, so its earlier runs have nothing
                    // left to fetch.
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
        let sink = watched_sink(emit, session.interrupter(), timeout);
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

    /// Drops a typed password, as when the user clears or replaces the connection's password.
    pub fn forget_password(&self, connection_id: &str) {
        self.inner.lock_or_recover().passwords.remove(connection_id);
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

    /// Opens the pane's connection again with its record and password. The lock is not held
    /// while opening, since a network engine can take seconds.
    fn reopen(&self, pane_id: &str) -> Result<Arc<dyn Session>, String> {
        let (record, password) = {
            let inner = self.inner.lock_or_recover();
            let pane = inner.panes.get(pane_id).ok_or("This pane is not connected.")?;
            (pane.record.clone(), pane.password.clone())
        };
        let session: Arc<dyn Session> = Arc::from(
            (self.open)(&record, password.as_ref().map(|p| p.expose()))
                .map_err(|e| format!("Could not reconnect: {}", scrub(e, password.as_deref())))?,
        );
        let old = {
            let mut inner = self.inner.lock_or_recover();
            let pane = inner.panes.get_mut(pane_id).ok_or("This pane is not connected.")?;
            pane.dropped = false;
            std::mem::replace(&mut pane.session, session.clone())
        };
        old.close();
        Ok(session)
    }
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

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| e.to_string())?
}

fn record_for(app: &AppHandle, connection_id: &str) -> Result<ConnectionRecord, String> {
    let value = crate::workspace::connection_by_id(app, connection_id)?;
    serde_json::from_value(value).map_err(|e| format!("The saved connection is not valid: {e}"))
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
) -> Result<SessionInfo, String> {
    let password = password.map(Secret::new);
    blocking(move || {
        let record = record_for(&app, &connection_id)?;
        let state = app.state::<DatabaseState>();
        state.connect(&pane_id, record, password, |id| {
            credential_target(id).ok().and_then(|t| credential_store::read(&t))
        })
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

/// Opens the native picker for a SQLite file. `None` means the dialog was cancelled.
#[tauri::command]
pub async fn db_pick_file(app: AppHandle, current: Option<String>) -> Result<Option<String>, String> {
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
        let picked = dialog
            .add_filter("SQLite databases", &SQLITE_EXTENSIONS)
            .add_filter("All files", &["*"])
            .blocking_pick_file();
        let Some(picked) = picked else { return Ok(None) };
        let path = picked.into_path().map_err(|e| e.to_string())?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{Engine, Tag};
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    fn record(id: &str, auth: Option<Auth>, path: Option<String>) -> ConnectionRecord {
        ConnectionRecord {
            id: id.into(),
            name: "Test".into(),
            engine: Engine::Sqlite,
            host: None,
            port: None,
            database: None,
            user: Some("me".into()),
            path,
            auth,
            token_command: None,
            save_password: false,
            tls: None,
            read_only: false,
            tag: Tag::None,
            color: None,
        }
    }

    struct NoInterrupt;
    impl Interrupter for NoInterrupt {
        fn interrupt(&self) {}
    }

    /// A session whose runs end at once, or fail as a dropped connection would.
    struct FakeSession {
        fail: Arc<AtomicBool>,
        in_transaction: bool,
    }

    impl Session for FakeSession {
        fn info(&self) -> SessionInfo {
            SessionInfo {
                server_version: "fake".into(),
                database: "main".into(),
                read_only_enforced: false,
                in_transaction: self.in_transaction,
            }
        }
        fn run(&self, _script: String, _options: RunOptions, mut sink: EventSink) -> Result<(), String> {
            if self.fail.load(Ordering::SeqCst) {
                return Err("The database session is closed.".into());
            }
            sink(RunEvent::Done { elapsed_ms: 0, in_transaction: self.in_transaction, cancelled: false });
            Ok(())
        }
        fn fetch_more(&self, _: usize, _: usize, mut sink: EventSink) -> Result<(), String> {
            sink(RunEvent::Done { elapsed_ms: 0, in_transaction: false, cancelled: false });
            Ok(())
        }
        fn in_transaction(&self) -> bool {
            self.in_transaction
        }
        fn interrupter(&self) -> Arc<dyn Interrupter> {
            Arc::new(NoInterrupt)
        }
        fn cell_value(&self, result_index: usize, _: usize, _: usize) -> Option<CellValue> {
            (result_index == 0).then(|| CellValue { text: Some("whole".into()), binary: false })
        }
        fn close(&self) {}
    }

    /// Records each open's password, and makes sessions whose first opens fail at run time.
    struct Fake {
        opens: Arc<Mutex<Vec<Option<String>>>>,
        state: DatabaseState,
    }

    fn fake(in_transaction: bool, failing_opens: usize) -> Fake {
        let opens = Arc::new(Mutex::new(Vec::new()));
        let seen = opens.clone();
        let state = DatabaseState::with_opener(Box::new(move |_record, password| {
            let mut seen = seen.lock_or_recover();
            seen.push(password);
            let fail = seen.len() <= failing_opens;
            Ok(Box::new(FakeSession { fail: Arc::new(AtomicBool::new(fail)), in_transaction }))
        }));
        Fake { opens, state }
    }

    fn emitter() -> (Emit, mpsc::Receiver<RunEvent>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        (Arc::new(move |e| { let _ = tx.lock_or_recover().send(e); }), rx)
    }

    const OPTIONS: RunOptions = RunOptions { limit: 100, max_rows: 1000 };

    #[test]
    fn target_is_per_connection_and_rejects_bad_ids() {
        assert_eq!(credential_target("abc").unwrap(), "bashboard:db/abc");
        assert!(credential_target("").is_err());
        assert!(credential_target("a b").is_err());
    }

    #[test]
    fn password_comes_from_the_argument_then_memory_then_the_store() {
        let f = fake(false, 0);
        let rec = record("c1", Some(Auth::Password), None);
        f.state.connect("p", rec.clone(), None, |_| Some("stored".into())).unwrap();
        f.state.connect("p", rec.clone(), Some(Secret::new("typed".into())), |_| Some("stored".into())).unwrap();
        f.state.connect("p", rec.clone(), None, |_| Some("stored".into())).unwrap();
        f.state.forget_password("c1");
        f.state.connect("p", rec.clone(), None, |_| None).unwrap();
        // Another auth mode never consults memory or the store.
        f.state.connect("p", record("c1", None, None), None, |_| Some("stored".into())).unwrap();
        assert_eq!(
            *f.opens.lock_or_recover(),
            vec![Some("stored".into()), Some("typed".into()), Some("typed".into()), None, None]
        );
    }

    #[test]
    fn a_failed_connect_does_not_reveal_the_password() {
        let state = DatabaseState::with_opener(Box::new(|_, password| {
            Err(format!("login failed for password={}", password.unwrap_or_default()))
        }));
        let error = state
            .connect("p", record("c", Some(Auth::Password), None), Some(Secret::new("hunter2".into())), |_| None)
            .err()
            .unwrap();
        assert!(!error.contains("hunter2"), "{error}");
        // A real SQLite open failure, too.
        let real = DatabaseState::default();
        let missing = std::env::temp_dir().join("bashboard-db-missing-file.sqlite");
        let error = real
            .connect(
                "p",
                record("c", Some(Auth::Password), Some(missing.to_string_lossy().into_owned())),
                Some(Secret::new("hunter2".into())),
                |_| None,
            )
            .err()
            .unwrap();
        assert!(!error.contains("hunter2"), "{error}");
    }

    #[test]
    fn a_dropped_session_is_reopened_once_with_the_same_password() {
        let f = fake(false, 1);
        f.state
            .connect("p", record("c", Some(Auth::Password), None), Some(Secret::new("pw".into())), |_| None)
            .unwrap();
        let (emit, rx) = emitter();
        f.state.run("p", "select 1".into(), OPTIONS, None, emit).unwrap();
        assert!(matches!(rx.recv().unwrap(), RunEvent::Done { .. }));
        assert_eq!(*f.opens.lock_or_recover(), vec![Some("pw".into()), Some("pw".into())]);
    }

    #[test]
    fn a_session_that_keeps_failing_reports_the_error_after_one_reopen() {
        let f = fake(false, 2);
        f.state.connect("p", record("c", None, None), None, |_| None).unwrap();
        let (emit, _rx) = emitter();
        assert!(f.state.run("p", "select 1".into(), OPTIONS, None, emit).is_err());
        assert_eq!(f.opens.lock_or_recover().len(), 2);
    }

    #[test]
    fn a_drop_with_a_transaction_open_is_an_error_and_the_next_run_reconnects() {
        let f = fake(true, 1);
        f.state.connect("p", record("c", None, None), None, |_| None).unwrap();
        let (emit, _rx) = emitter();
        let error = f.state.run("p", "select 1".into(), OPTIONS, None, emit.clone()).err().unwrap();
        assert!(error.contains("transaction"), "{error}");
        assert_eq!(f.opens.lock_or_recover().len(), 1);
        assert!(f.state.run("p", "select 1".into(), OPTIONS, None, emit).is_ok());
        assert_eq!(f.opens.lock_or_recover().len(), 2);
    }

    #[test]
    fn runs_are_tracked_per_pane_and_replaced_by_the_next_run() {
        let f = fake(false, 0);
        f.state.connect("a", record("c", None, None), None, |_| None).unwrap();
        f.state.connect("b", record("c", None, None), None, |_| None).unwrap();
        let (emit, _rx) = emitter();
        let a1 = f.state.run("a", "x".into(), OPTIONS, None, emit.clone()).unwrap();
        let b1 = f.state.run("b", "x".into(), OPTIONS, None, emit.clone()).unwrap();
        assert_ne!(a1, b1);
        assert!(f.state.fetch_more(&a1, 0, 10, None).is_ok());
        let a2 = f.state.run("a", "x".into(), OPTIONS, None, emit.clone()).unwrap();
        assert!(f.state.fetch_more(&a1, 0, 10, None).is_err());
        assert!(f.state.fetch_more(&a2, 0, 10, None).is_ok());
        assert!(f.state.fetch_more(&b1, 0, 10, None).is_ok());
        f.state.cancel("run-unknown");
        f.state.disconnect("b");
        assert!(f.state.fetch_more(&b1, 0, 10, None).is_err());
        assert!(f.state.run("b", "x".into(), OPTIONS, None, emit).is_err());
        assert_eq!(f.state.cell("a", 0, 0, 0).unwrap().text.as_deref(), Some("whole"));
        assert!(f.state.cell("a", 1, 0, 0).is_err());
    }

    #[test]
    fn a_timeout_interrupts_a_long_query() {
        let path = std::env::temp_dir().join(format!("bashboard-db-timeout-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        rusqlite::Connection::open(&path).unwrap().execute_batch("CREATE TABLE t(x);").unwrap();
        let state = DatabaseState::default();
        state.connect("p", record("c", None, Some(path.to_string_lossy().into_owned())), None, |_| None).unwrap();
        let (emit, rx) = emitter();
        let started = Instant::now();
        state
            .run(
                "p",
                "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c;".into(),
                OPTIONS,
                Some(Duration::from_millis(300)),
                emit,
            )
            .unwrap();
        let mut events = Vec::new();
        loop {
            let event = rx.recv_timeout(Duration::from_secs(20)).expect("the run ends");
            let done = matches!(event, RunEvent::Done { .. });
            events.push(event);
            if done {
                break;
            }
        }
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(events.iter().any(|e| matches!(e, RunEvent::Message { text } if text.contains("timed out"))));
        assert!(matches!(events.last(), Some(RunEvent::Done { cancelled: true, .. })));
        state.disconnect("p");
        let _ = std::fs::remove_file(&path);
    }
}
