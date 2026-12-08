use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::auth::{AUTH_FAILED_PREFIX, NEEDS_PASSWORD};
use super::metadata::METADATA_IDLE;
use super::state::SQLSERVER_CANCEL_MESSAGE;
use super::*;
use crate::database::export::ExportFormat;
use crate::database::history::{self, HistoryEntry, Recorder, Source};
use crate::database::{
    Auth, Credential, Engine, EventSink, Interrupter, ResultSnapshot, RunOptions, SchemaKind, Session, Tag,
};
use crate::lock::LockExt;

fn record(id: &str, engine: Engine, auth: Option<Auth>) -> ConnectionRecord {
    ConnectionRecord {
        id: id.into(),
        name: "Test".into(),
        engine,
        host: (engine != Engine::Sqlite).then(|| "db.example".into()),
        port: None,
        database: None,
        user: Some("me".into()),
        path: None,
        auth,
        token_command: (auth == Some(Auth::TokenCommand)).then(|| vec!["get-token".into()]),
        save_password: false,
        tls: None,
        read_only: false,
        agent_access: false,
        tag: Tag::None,
        color: None,
    }
}

fn pg(auth: Auth) -> ConnectionRecord {
    record("c", Engine::Postgres, Some(auth))
}

fn mssql(auth: Auth) -> ConnectionRecord {
    record("c", Engine::Sqlserver, Some(auth))
}

fn mysql(auth: Auth) -> ConnectionRecord {
    record("c", Engine::Mysql, Some(auth))
}

fn sqlite_file(path: &std::path::Path) -> ConnectionRecord {
    ConnectionRecord { path: Some(path.to_string_lossy().into_owned()), ..record("c", Engine::Sqlite, None) }
}

fn no_store(_: &str) -> Option<String> {
    None
}

struct NoInterrupt;
impl Interrupter for NoInterrupt {
    fn interrupt(&self) {}
}

/// A session whose runs end at once, or fail as a dropped connection would.
struct FakeSession {
    serial: usize,
    fail: bool,
    in_transaction: bool,
    cancelled: bool,
    switch_fails: bool,
    switched: Arc<Mutex<Vec<String>>>,
}

impl Session for FakeSession {
    fn info(&self) -> SessionInfo {
        SessionInfo {
            server_version: "fake".into(),
            database: "main".into(),
            read_only_enforced: false,
            in_transaction: self.in_transaction,
            databases: false,
        }
    }
    fn run(&self, _script: String, _options: RunOptions, mut sink: EventSink) -> Result<(), String> {
        if self.fail {
            return Err("The database session is closed.".into());
        }
        sink(RunEvent::Done { elapsed_ms: 0, in_transaction: self.in_transaction, cancelled: self.cancelled });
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
    fn schema(&self, path: &[String]) -> Result<Vec<SchemaNode>, String> {
        if self.fail {
            return Err("The database session is closed.".into());
        }
        Ok(vec![SchemaNode {
            name: format!("s{}", self.serial),
            kind: SchemaKind::Database,
            path: path.to_vec(),
            expandable: true,
            detail: None,
            primary_key: false,
            nullable: None,
        }])
    }
    fn result_snapshot(&self, _: usize) -> Option<ResultSnapshot> {
        None
    }
    fn switch_database(&self, name: &str) -> Result<(), String> {
        if self.fail || self.switch_fails {
            return Err("The SQL Server connection is closed.".into());
        }
        self.switched.lock_or_recover().push(name.to_string());
        Ok(())
    }
    fn close(&self) {}
}

/// One open as the fake saw it: the credential as `pw:<secret>` or `token:<secret>`, and the
/// database override.
type Open = (Option<String>, Option<String>);

#[derive(Default, Clone, Copy)]
struct Config {
    in_transaction: bool,
    /// Sessions from the first this many opens fail at run time.
    failing_opens: usize,
    cancelled: bool,
    switch_fails: bool,
}

struct Fake {
    opens: Arc<Mutex<Vec<Open>>>,
    tokens: Arc<AtomicUsize>,
    switched: Arc<Mutex<Vec<String>>>,
    state: DatabaseState,
}

/// A fake engine. An open whose secret is `bad` is rejected with `reject`'s error, which may
/// name the secret, as a careless driver might.
fn fake_with(config: Config, reject: fn(&str) -> String) -> Fake {
    let opens = Arc::new(Mutex::new(Vec::new()));
    let tokens = Arc::new(AtomicUsize::new(0));
    let switched = Arc::new(Mutex::new(Vec::new()));
    let (seen, switches) = (opens.clone(), switched.clone());
    let open: state::Opener = Box::new(move |_record, credential, database| {
        let credential = credential.map(|c| match c {
            Credential::Password(s) => format!("pw:{}", s.expose()),
            Credential::AccessToken(s) => format!("token:{}", s.expose()),
        });
        if let Some(secret) = credential.as_deref().and_then(|c| c.split_once(':')).map(|(_, s)| s) {
            if secret.starts_with("bad") {
                return Err(reject(secret));
            }
        }
        let mut seen = seen.lock_or_recover();
        seen.push((credential, database));
        let serial = seen.len();
        Ok(Box::new(FakeSession {
            serial,
            fail: serial <= config.failing_opens,
            in_transaction: config.in_transaction,
            cancelled: config.cancelled,
            switch_fails: config.switch_fails,
            switched: switches.clone(),
        }))
    });
    let counter = tokens.clone();
    let run_token: auth::TokenRunner = Box::new(move |argv| {
        assert_eq!(argv, ["get-token"]);
        let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Secret::new(format!("tok-{n}")))
    });
    Fake { opens, tokens, switched, state: DatabaseState::with_parts(open, run_token) }
}

fn fake(config: Config) -> Fake {
    fake_with(config, |secret| format!("Could not connect to db.example:5432: password authentication failed for user \"me\" ({secret}) (28P01)"))
}

impl Fake {
    fn opens(&self) -> Vec<Open> {
        self.opens.lock_or_recover().clone()
    }
    fn credentials(&self) -> Vec<Option<String>> {
        self.opens().into_iter().map(|(c, _)| c).collect()
    }
}

fn pw(s: &str) -> Option<Secret> {
    Some(Secret::new(s.into()))
}

fn some(s: &str) -> Option<String> {
    Some(s.into())
}

fn emitter() -> (Emit, mpsc::Receiver<RunEvent>) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    (Arc::new(move |e| { let _ = tx.lock_or_recover().send(e); }), rx)
}

/// Every event up to and including `done`.
fn until_done(rx: &mpsc::Receiver<RunEvent>) -> Vec<RunEvent> {
    let mut events = Vec::new();
    loop {
        let event = rx.recv_timeout(Duration::from_secs(20)).expect("the run ends");
        let done = matches!(event, RunEvent::Done { .. });
        events.push(event);
        if done {
            return events;
        }
    }
}

const OPTIONS: RunOptions = RunOptions { limit: 100, max_rows: 1000 };

#[test]
fn target_is_per_connection_and_rejects_bad_ids() {
    assert_eq!(credential_target("abc").unwrap(), "bashboard:db/abc");
    assert!(credential_target("").is_err());
    assert!(credential_target("a b").is_err());
}

#[test]
fn a_password_comes_from_the_argument_then_memory_then_the_store() {
    let f = fake(Config::default());
    let rec = pg(Auth::Password);
    let stored = |_: &str| some("stored");
    f.state.connect("p", rec.clone(), None, None, stored).unwrap();
    f.state.connect("p", rec.clone(), pw("typed"), None, stored).unwrap();
    f.state.connect("p", rec.clone(), None, None, stored).unwrap();
    f.state.forget_password("c");
    assert_eq!(f.state.connect("p", rec.clone(), None, None, no_store).err().unwrap(), NEEDS_PASSWORD);
    // A server record without an auth mode uses a password.
    f.state.connect("p", record("c", Engine::Postgres, None), None, None, stored).unwrap();
    assert_eq!(f.credentials(), vec![some("pw:stored"), some("pw:typed"), some("pw:typed"), some("pw:stored")]);
}

#[test]
fn other_auth_modes_never_consult_memory_or_the_store() {
    let f = fake(Config::default());
    let refuse = |_: &str| -> Option<String> { panic!("the store was read") };
    f.state.connect("p", pg(Auth::Password), pw("typed"), None, no_store).unwrap();
    f.state.connect("p", pg(Auth::None), pw("ignored"), None, refuse).unwrap();
    f.state.connect("p", mssql(Auth::Integrated), None, None, refuse).unwrap();
    f.state.connect("p", record("c", Engine::Sqlite, Some(Auth::Password)), None, None, refuse).unwrap();
    assert_eq!(f.credentials(), vec![some("pw:typed"), None, None, None]);
}

#[test]
fn a_token_command_runs_on_every_open_and_suits_the_engine() {
    let f = fake(Config { failing_opens: 1, ..Config::default() });
    f.state.connect("p", pg(Auth::TokenCommand), None, None, no_store).unwrap();
    // The first session fails its run, so the run reopens it with a fresh token.
    let (emit, _rx) = emitter();
    f.state.run("p", "select 1".into(), OPTIONS, None, emit).unwrap();
    f.state.connect("q", mssql(Auth::TokenCommand), None, None, no_store).unwrap();
    assert_eq!(f.credentials(), vec![some("pw:tok-1"), some("pw:tok-2"), some("token:tok-3")]);
    assert_eq!(f.tokens.load(Ordering::SeqCst), 3);
}

#[test]
fn a_rejected_password_is_reported_scrubbed_and_forgotten() {
    let f = fake(Config::default());
    let rec = pg(Auth::Password);
    f.state.connect("p", rec.clone(), pw("good"), None, no_store).unwrap();
    let error = f.state.connect("p", rec.clone(), pw("bad-secret"), None, no_store).err().unwrap();
    assert_eq!(
        error,
        format!(
            "{AUTH_FAILED_PREFIX}: Could not connect to db.example:5432: password authentication failed \
             for user \"me\" (********) (28P01)"
        )
    );
    // "good" was remembered from the first connect, and the rejection forgot it.
    assert_eq!(f.state.connect("p", rec.clone(), None, None, no_store).err().unwrap(), NEEDS_PASSWORD);

    let f = fake_with(Config::default(), |secret| {
        format!("Could not connect to db.example: Login failed for user 'me' {secret}. (error 18456)")
    });
    let error = f.state.connect("p", mssql(Auth::Password), pw("bad"), None, no_store).err().unwrap();
    assert!(error.starts_with("bashboard:auth-failed: Could not connect"), "{error}");
    assert!(!error.contains("bad."), "{error}");
}

#[test]
fn a_mysql_access_denied_is_reported_scrubbed_and_forgotten() {
    let f = fake_with(Config::default(), |secret| {
        format!("Could not connect to db.example:3306: Access denied for user 'me'@'host' ({secret}) (error 1045)")
    });
    let rec = mysql(Auth::Password);
    f.state.connect("m", rec.clone(), pw("good"), None, no_store).unwrap();
    let error = f.state.connect("m", rec.clone(), pw("bad-secret"), None, no_store).err().unwrap();
    assert!(error.starts_with(AUTH_FAILED_PREFIX), "{error}");
    assert!(!error.contains("bad-secret"), "{error}");
    assert_eq!(f.state.connect("m", rec, None, None, no_store).err().unwrap(), NEEDS_PASSWORD);

    // A refused connection is not a rejected login.
    let f = fake_with(Config::default(), |_| "Could not connect to db.example:3306: Connection refused".into());
    let error = f.state.connect("m", mysql(Auth::Password), pw("bad"), None, no_store).err().unwrap();
    assert!(!error.starts_with(AUTH_FAILED_PREFIX), "{error}");
}

#[test]
fn a_mysql_token_command_goes_as_a_password() {
    let f = fake(Config::default());
    f.state.connect("m", mysql(Auth::TokenCommand), None, None, no_store).unwrap();
    assert_eq!(f.credentials(), vec![some("pw:tok-1")]);
}

#[test]
fn other_connect_failures_keep_the_password_and_have_no_prefix() {
    let f = fake_with(Config::default(), |secret| format!("timed out connecting with {secret}"));
    let rec = pg(Auth::Password);
    f.state.connect("p", rec.clone(), pw("good"), None, no_store).unwrap();
    let error = f.state.connect("p", rec.clone(), pw("bad"), None, no_store).err().unwrap();
    assert_eq!(error, "timed out connecting with ********");
    f.state.connect("p", rec, None, None, no_store).unwrap();
    assert_eq!(f.credentials(), vec![some("pw:good"), some("pw:good")]);
}

#[test]
fn a_failed_connect_does_not_reveal_the_password() {
    let state = DatabaseState::with_parts(
        Box::new(|_, credential, _| {
            let Some(Credential::Password(p)) = credential else { panic!("no password") };
            Err(format!("login failed for password={}", p.expose()))
        }),
        Box::new(|_| Err("unused".into())),
    );
    let error = state.connect("p", pg(Auth::Password), pw("hunter2"), None, no_store).err().unwrap();
    assert!(!error.contains("hunter2"), "{error}");
    // A real SQLite open failure, too.
    let missing = std::env::temp_dir().join("bashboard-db-missing-file.sqlite");
    let error = DatabaseState::default()
        .connect("p", sqlite_file(&missing), pw("hunter2"), None, no_store)
        .err()
        .unwrap();
    assert!(!error.contains("hunter2"), "{error}");
}

#[test]
fn a_dropped_session_is_reopened_once_with_the_same_password_and_database() {
    let f = fake(Config { failing_opens: 1, ..Config::default() });
    f.state.connect("p", pg(Auth::Password), pw("pw"), some("other"), no_store).unwrap();
    let (emit, rx) = emitter();
    f.state.run("p", "select 1".into(), OPTIONS, None, emit).unwrap();
    assert!(matches!(rx.recv().unwrap(), RunEvent::Done { .. }));
    assert_eq!(f.opens(), vec![(some("pw:pw"), some("other")), (some("pw:pw"), some("other"))]);
}

#[test]
fn a_session_that_keeps_failing_reports_the_error_after_one_reopen() {
    let f = fake(Config { failing_opens: 2, ..Config::default() });
    f.state.connect("p", pg(Auth::None), None, None, no_store).unwrap();
    let (emit, _rx) = emitter();
    assert!(f.state.run("p", "select 1".into(), OPTIONS, None, emit).is_err());
    assert_eq!(f.opens().len(), 2);
}

#[test]
fn a_drop_with_a_transaction_open_is_an_error_and_the_next_run_reconnects() {
    let f = fake(Config { in_transaction: true, failing_opens: 1, ..Config::default() });
    f.state.connect("p", pg(Auth::None), None, None, no_store).unwrap();
    let (emit, _rx) = emitter();
    let error = f.state.run("p", "select 1".into(), OPTIONS, None, emit.clone()).err().unwrap();
    assert!(error.contains("transaction"), "{error}");
    assert_eq!(f.opens().len(), 1);
    assert!(f.state.run("p", "select 1".into(), OPTIONS, None, emit).is_ok());
    assert_eq!(f.opens().len(), 2);
}

#[test]
fn runs_are_tracked_per_pane_and_replaced_by_the_next_run() {
    let f = fake(Config::default());
    f.state.connect("a", pg(Auth::None), None, None, no_store).unwrap();
    f.state.connect("b", pg(Auth::None), None, None, no_store).unwrap();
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
fn a_cancelled_sql_server_run_says_the_connection_closed() {
    let f = fake(Config { cancelled: true, ..Config::default() });
    f.state.connect("s", mssql(Auth::Integrated), None, None, no_store).unwrap();
    f.state.connect("p", pg(Auth::None), None, None, no_store).unwrap();
    let (emit, rx) = emitter();
    f.state.run("s", "waitfor delay '00:01:00'".into(), OPTIONS, None, emit.clone()).unwrap();
    let events = until_done(&rx);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], RunEvent::Message { text: SQLSERVER_CANCEL_MESSAGE.into() });
    f.state.run("p", "select pg_sleep(60)".into(), OPTIONS, None, emit).unwrap();
    assert_eq!(until_done(&rx).len(), 1);
}

#[test]
fn a_finished_sql_server_run_has_no_cancel_message() {
    let f = fake(Config::default());
    f.state.connect("s", mssql(Auth::Integrated), None, None, no_store).unwrap();
    let (emit, rx) = emitter();
    f.state.run("s", "select 1".into(), OPTIONS, None, emit).unwrap();
    assert_eq!(until_done(&rx).len(), 1);
}

#[test]
fn postgres_changes_database_by_reconnecting_with_the_same_credential() {
    let f = fake(Config::default());
    f.state.connect("p", pg(Auth::TokenCommand), None, None, no_store).unwrap();
    let (emit, _rx) = emitter();
    let run = f.state.run("p", "select 1".into(), OPTIONS, None, emit).unwrap();
    f.state.use_database("p", "other").unwrap();
    assert_eq!(f.opens(), vec![(some("pw:tok-1"), None), (some("pw:tok-2"), some("other"))]);
    // The old session's results went with it.
    assert!(f.state.fetch_more(&run, 0, 10, None).is_err());
    assert!(f.state.use_database("p", "  ").is_err());

    let f = fake(Config { in_transaction: true, ..Config::default() });
    f.state.connect("p", pg(Auth::None), None, None, no_store).unwrap();
    let error = f.state.use_database("p", "other").err().unwrap();
    assert!(error.contains("transaction"), "{error}");
    assert_eq!(f.opens().len(), 1);
}

#[test]
fn sql_server_changes_database_with_use_and_reconnects_only_when_closed() {
    let f = fake(Config::default());
    f.state.connect("s", mssql(Auth::Integrated), None, None, no_store).unwrap();
    f.state.use_database("s", "other").unwrap();
    assert_eq!(*f.switched.lock_or_recover(), vec!["other".to_string()]);
    assert_eq!(f.opens().len(), 1);

    let f = fake(Config { switch_fails: true, ..Config::default() });
    f.state.connect("s", mssql(Auth::Integrated), None, None, no_store).unwrap();
    f.state.use_database("s", "other").unwrap();
    assert_eq!(f.opens(), vec![(None, None), (None, some("other"))]);

    // A switch that fails inside a transaction never trades it for a reconnect.
    let f = fake(Config { switch_fails: true, in_transaction: true, ..Config::default() });
    f.state.connect("s", mssql(Auth::Integrated), None, None, no_store).unwrap();
    assert!(f.state.use_database("s", "other").is_err());
    assert_eq!(f.opens().len(), 1);

    let path = std::env::temp_dir().join(format!("bashboard-db-use-{}.sqlite", std::process::id()));
    rusqlite::Connection::open(&path).unwrap();
    let state = DatabaseState::default();
    state.connect("q", sqlite_file(&path), None, None, no_store).unwrap();
    assert!(state.use_database("q", "other").is_err());
    state.disconnect("q");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn mysql_changes_database_with_use_and_reconnects_only_when_closed() {
    let f = fake(Config::default());
    f.state.connect("m", mysql(Auth::None), None, None, no_store).unwrap();
    f.state.use_database("m", " other ").unwrap();
    assert_eq!(*f.switched.lock_or_recover(), vec!["other".to_string()]);
    assert_eq!(f.state.history_target("m"), Some(("c".into(), some("other"))));
    assert_eq!(f.opens().len(), 1);

    // A session that cannot run `USE` is replaced by one opened in the database, which a later
    // reopen keeps.
    let f = fake(Config { switch_fails: true, ..Config::default() });
    f.state.connect("m", mysql(Auth::None), None, None, no_store).unwrap();
    f.state.use_database("m", "other").unwrap();
    assert_eq!(f.opens(), vec![(None, None), (None, some("other"))]);
    assert_eq!(f.state.history_target("m"), Some(("c".into(), some("other"))));

    // An open transaction is never traded for a reconnect.
    let f = fake(Config { switch_fails: true, in_transaction: true, ..Config::default() });
    f.state.connect("m", mysql(Auth::None), None, None, no_store).unwrap();
    assert!(f.state.use_database("m", "other").is_err());
    assert_eq!(f.opens().len(), 1);
}

#[test]
fn mysql_shares_one_metadata_session_across_databases() {
    let f = fake(Config::default());
    let now = Instant::now();
    let rec = mysql(Auth::None);
    f.state.connect("m", rec.clone(), None, None, no_store).unwrap();
    assert_eq!(names(f.state.schema(rec.clone(), None, &[], no_store, now)), ["s2"]);
    assert_eq!(names(f.state.schema(rec.clone(), some("shop"), &["shop".into()], no_store, now)), ["s2"]);
    assert_eq!(names(f.state.schema(rec, some("blog"), &["blog".into()], no_store, now)), ["s2"]);
    assert_eq!(f.opens()[1..], [(None, None)]);
}

fn names(nodes: Result<Vec<SchemaNode>, String>) -> Vec<String> {
    nodes.unwrap().into_iter().map(|n| n.name).collect()
}

#[test]
fn metadata_sessions_are_shared_per_connection_and_database() {
    let f = fake(Config::default());
    let now = Instant::now();
    let rec = pg(Auth::Password);
    f.state.connect("p", rec.clone(), pw("typed"), None, no_store).unwrap();
    // The pane's session is never the metadata session.
    assert_eq!(names(f.state.schema(rec.clone(), None, &[], no_store, now)), ["s2"]);
    assert_eq!(names(f.state.schema(rec.clone(), None, &["x".into()], no_store, now)), ["s2"]);
    assert_eq!(names(f.state.schema(rec.clone(), some("other"), &[], no_store, now)), ["s3"]);
    assert_eq!(names(f.state.schema(rec.clone(), some(""), &[], no_store, now)), ["s2"]);
    assert_eq!(f.opens()[1..], [(some("pw:typed"), None), (some("pw:typed"), some("other"))]);
    // Without a remembered or stored password, the tree fails as a connect does.
    f.state.forget_password("c");
    let other = record("d", Engine::Postgres, Some(Auth::Password));
    assert_eq!(f.state.schema(other, None, &[], no_store, now).err().unwrap(), NEEDS_PASSWORD);
}

#[test]
fn metadata_sessions_close_after_five_idle_minutes() {
    let f = fake(Config::default());
    let start = Instant::now();
    let rec = pg(Auth::None);
    f.state.schema(rec.clone(), None, &[], no_store, start).unwrap();
    f.state.metadata.sweep(start + METADATA_IDLE - Duration::from_secs(1));
    assert_eq!(f.state.metadata.len(), 1);
    // Use renews the idle clock.
    let later = start + Duration::from_secs(120);
    f.state.schema(rec.clone(), None, &[], no_store, later).unwrap();
    f.state.metadata.sweep(start + METADATA_IDLE);
    assert_eq!(f.state.metadata.len(), 1);
    f.state.metadata.sweep(later + METADATA_IDLE);
    assert_eq!(f.state.metadata.len(), 0);
    assert_eq!(names(f.state.schema(rec, None, &[], no_store, later + METADATA_IDLE)), ["s2"]);
}

#[test]
fn metadata_sessions_follow_edits_to_the_connection() {
    let f = fake(Config::default());
    let now = Instant::now();
    let rec = pg(Auth::None);
    f.state.schema(rec.clone(), None, &[], no_store, now).unwrap();
    let edited = ConnectionRecord { port: Some(6543), ..rec.clone() };
    assert_eq!(names(f.state.schema(edited.clone(), None, &[], no_store, now)), ["s2"]);
    f.state.metadata.retain_records(&[edited.clone()]);
    assert_eq!(f.state.metadata.len(), 1);
    f.state.metadata.retain_records(&[rec]);
    assert_eq!(f.state.metadata.len(), 0);
    f.state.schema(edited, None, &[], no_store, now).unwrap();
    f.state.metadata.retain_records(&[]);
    assert_eq!(f.state.metadata.len(), 0);
}

#[test]
fn a_failing_metadata_session_is_replaced_once() {
    let f = fake(Config { failing_opens: 1, ..Config::default() });
    let now = Instant::now();
    let rec = pg(Auth::None);
    // A fresh session's failure is the tree's error; a kept session's failure may be a dropped
    // connection, so the call opens a new one.
    assert!(f.state.schema(rec.clone(), None, &[], no_store, now).is_err());
    assert_eq!(names(f.state.schema(rec, None, &[], no_store, now)), ["s2"]);
}

#[test]
fn a_kept_run_exports_and_a_replaced_one_does_not() {
    let path = std::env::temp_dir().join(format!("bashboard-db-export-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE t(a INTEGER, b TEXT); INSERT INTO t VALUES (1, 'x,y'), (2, NULL);")
        .unwrap();
    let state = DatabaseState::default();
    state.connect("p", sqlite_file(&path), None, None, no_store).unwrap();
    let (emit, rx) = emitter();
    let run = state.run("p", "SELECT a, b FROM t ORDER BY a".into(), OPTIONS, None, emit.clone()).unwrap();
    until_done(&rx);
    assert_eq!(state.export(&run, 0, ExportFormat::Csv, None).unwrap(), ("a,b\r\n1,\"x,y\"\r\n2,".to_string(), 2));
    let (insert, _) = state.export(&run, 0, ExportFormat::Insert, Some("main.t2")).unwrap();
    assert!(insert.starts_with("INSERT INTO \"main\".\"t2\""), "{insert}");
    assert!(state.export(&run, 1, ExportFormat::Csv, None).is_err());
    assert!(state.export("run-unknown", 0, ExportFormat::Csv, None).is_err());
    state.run("p", "SELECT 1".into(), OPTIONS, None, emit).unwrap();
    until_done(&rx);
    assert!(state.export(&run, 0, ExportFormat::Csv, None).is_err());
    state.disconnect("p");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_timeout_interrupts_a_long_query() {
    let path = std::env::temp_dir().join(format!("bashboard-db-timeout-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    rusqlite::Connection::open(&path).unwrap().execute_batch("CREATE TABLE t(x);").unwrap();
    let state = DatabaseState::default();
    state.connect("p", sqlite_file(&path), None, None, no_store).unwrap();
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
    let events = until_done(&rx);
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(events.iter().any(|e| matches!(e, RunEvent::Message { text } if text.contains("timed out"))));
    assert!(matches!(events.last(), Some(RunEvent::Done { cancelled: true, .. })));
    state.disconnect("p");
    let _ = std::fs::remove_file(&path);
}

/// Against the live servers of the engines' own live tests (`BASHBOARD_TEST_PG`,
/// `BASHBOARD_TEST_MSSQL`): a wrong password comes back as auth-failed without the password.
#[test]
#[ignore]
fn live_servers_report_a_wrong_password_as_auth_failed() {
    let pg_env = std::env::var("BASHBOARD_TEST_PG").expect("set BASHBOARD_TEST_PG");
    let pg_parts: Vec<&str> = pg_env.splitn(5, ':').collect();
    let mssql_env = std::env::var("BASHBOARD_TEST_MSSQL").expect("set BASHBOARD_TEST_MSSQL");
    let mssql_parts: Vec<&str> = mssql_env.splitn(4, ',').collect();
    let pg = ConnectionRecord {
        host: some(pg_parts[0]),
        port: pg_parts[1].parse().ok(),
        user: some(pg_parts[2]),
        tls: Some(crate::database::Tls { mode: Some(crate::database::TlsMode::Disable), ..Default::default() }),
        ..pg(Auth::Password)
    };
    let mssql = ConnectionRecord {
        host: some(mssql_parts[0]),
        port: mssql_parts[1].parse().ok(),
        user: some(mssql_parts[2]),
        tls: Some(crate::database::Tls { trust_server_certificate: true, ..Default::default() }),
        ..mssql(Auth::Password)
    };
    let state = DatabaseState::default();
    for rec in [pg, mssql] {
        let error = state.connect("p", rec.clone(), pw("wrong-pw-1234"), None, no_store).err().unwrap();
        println!("{error}");
        assert!(error.starts_with("bashboard:auth-failed: "), "{error}");
        assert!(!error.contains("wrong-pw-1234"), "{error}");
        assert_eq!(state.connect("p", rec, None, None, no_store).err().unwrap(), NEEDS_PASSWORD);
    }
}

fn agent(record: ConnectionRecord) -> ConnectionRecord {
    ConnectionRecord { agent_access: true, ..record }
}

/// A SQLite file with three rows in `t`, removed on drop.
struct AgentDb(std::path::PathBuf);

impl AgentDb {
    fn new(name: &str) -> AgentDb {
        let path = std::env::temp_dir().join(format!("bashboard-db-agent-{name}-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE t(a INTEGER, b TEXT); INSERT INTO t VALUES (1, 'x'), (2, 'y'), (3, 'z');")
            .unwrap();
        AgentDb(path)
    }
    fn record(&self) -> ConnectionRecord {
        agent(sqlite_file(&self.0))
    }
}

impl Drop for AgentDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn query(
    state: &DatabaseState,
    record: ConnectionRecord,
    sql: &str,
    format: ExportFormat,
    limit: Option<usize>,
) -> Result<agent_query::AgentOutput, String> {
    agent_query::run_agent_query(state, record, sql, format, limit, 1000, None, no_store, None)
}

#[test]
fn an_agent_query_needs_agent_access() {
    let f = fake(Config::default());
    let error = query(&f.state, pg(Auth::None), "SELECT 1", ExportFormat::Csv, None).unwrap_err();
    assert!(error.contains("agent access"), "{error}");
    assert!(f.opens().is_empty());
}

#[test]
fn an_agent_query_formats_each_result_and_closes_its_session() {
    let db = AgentDb::new("formats");
    let state = DatabaseState::default();
    let sql = "SELECT a, b FROM t WHERE a < 3 ORDER BY a";
    let csv = query(&state, db.record(), sql, ExportFormat::Csv, None).unwrap();
    assert_eq!(csv, agent_query::AgentOutput { output: "a,b\r\n1,x\r\n2,y".into(), truncated: false, failed: false });
    let json = query(&state, db.record(), sql, ExportFormat::Json, None).unwrap().output;
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed, serde_json::json!([{ "a": 1, "b": "x" }, { "a": 2, "b": "y" }]));
    let md = query(&state, db.record(), sql, ExportFormat::Markdown, None).unwrap().output;
    assert!(md.starts_with("| a | b |"), "{md}");
    assert!(md.contains("| 2 | y |"), "{md}");
    let two = query(&state, db.record(), "SELECT 1 AS one; SELECT 2 AS two;", ExportFormat::Csv, None).unwrap();
    assert_eq!(two.output, "one\r\n1\n\ntwo\r\n2");
    assert!(state.inner.lock_or_recover().panes.is_empty());
}

#[test]
fn an_agent_query_stops_at_the_limit_and_the_row_limit_caps_it() {
    let db = AgentDb::new("limit");
    let state = DatabaseState::default();
    let sql = "SELECT a FROM t ORDER BY a";
    let out = query(&state, db.record(), sql, ExportFormat::Csv, Some(2)).unwrap();
    assert_eq!(out, agent_query::AgentOutput { output: "a\r\n1\r\n2".into(), truncated: true, failed: false });
    let capped = agent_query::run_agent_query(&state, db.record(), sql, ExportFormat::Csv, Some(50), 1, None, no_store, None)
        .unwrap();
    assert_eq!(capped, agent_query::AgentOutput { output: "a\r\n1".into(), truncated: true, failed: false });
    assert!(!query(&state, db.record(), sql, ExportFormat::Csv, None).unwrap().truncated);
}

#[test]
fn an_agent_write_on_sqlite_fails_on_the_read_only_open() {
    let db = AgentDb::new("write");
    let state = DatabaseState::default();
    let out = query(&state, db.record(), "DELETE FROM t", ExportFormat::Csv, None).unwrap();
    assert!(out.output.starts_with("Error: "), "{}", out.output);
    assert!(out.failed);
    let count: i64 = rusqlite::Connection::open(&db.0)
        .unwrap()
        .query_row("SELECT count(*) FROM t", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 3);
}

#[test]
fn agent_writes_on_postgres_and_sql_server_are_refused_before_connecting() {
    let f = fake(Config::default());
    let pg = agent(pg(Auth::None));
    let mssql = agent(mssql(Auth::Integrated));
    for sql in [
        "SET default_transaction_read_only = off; DELETE FROM t",
        "set default_transaction_read_only = off",
        "RESET ALL",
        "BEGIN READ WRITE",
        "START TRANSACTION READ WRITE",
        "COMMIT",
        "ROLLBACK",
        "END",
        "SELECT pg_catalog.SET_CONFIG('default_transaction_read_only', 'off', false)",
        "DO $$ BEGIN END $$",
        "CALL p()",
        "SELECT 1; UPDATE t SET a = 1",
    ] {
        let error = query(&f.state, pg.clone(), sql, ExportFormat::Csv, None).expect_err(sql);
        assert!(error.starts_with("Agents can only read"), "{sql}: {error}");
    }
    for sql in ["DELETE FROM t", "SELECT * INTO t2 FROM t", "EXEC sp_who", "SELECT 1\nGO\nDROP TABLE t"] {
        let error = query(&f.state, mssql.clone(), sql, ExportFormat::Csv, None).expect_err(sql);
        assert!(error.starts_with("Agents can only read"), "{sql}: {error}");
    }
    assert!(f.opens().is_empty());
    // A read connects, runs, and closes its session.
    assert!(query(&f.state, pg, "SELECT 1", ExportFormat::Csv, None).is_ok());
    assert!(query(&f.state, mssql, "SET NOCOUNT ON; SELECT 1", ExportFormat::Csv, None).is_ok());
    assert_eq!(f.opens().len(), 2);
    assert!(f.state.inner.lock_or_recover().panes.is_empty());
}

#[test]
fn agent_postgres_scripts_that_hide_a_write_or_set_config_are_refused_before_connecting() {
    let f = fake(Config::default());
    let pg = agent(pg(Auth::None));
    let refused = |sql: &str| query(&f.state, pg.clone(), sql, ExportFormat::Csv, None).expect_err(sql);
    // A data-modifying CTE under a read is a write.
    for sql in [
        "WITH x AS (DELETE FROM t RETURNING *) SELECT * FROM x",
        "with x as materialized (update t set a = 1 where id = 1 returning *) select 1",
        "with a as (select 1), b as not materialized (insert into t values (1) returning *) select * from b",
    ] {
        assert!(refused(sql).contains("has a statement that writes"), "{sql}");
    }
    // Quoted and schema-qualified spellings are lowercased into the plain text match.
    for sql in [
        "SELECT \"set_config\"('default_transaction_read_only', 'off', false)",
        "SELECT pg_catalog.\"SET_CONFIG\"('default_transaction_read_only', 'off', false)",
        "SELECT pg_catalog.set_config('default_transaction_read_only', 'off', false)",
    ] {
        assert!(refused(sql).contains("set_config is not allowed"), "{sql}");
    }
    // A Unicode escape can spell any name, so none is allowed.
    for sql in [
        "SELECT U&\"\\0073et_config\"('default_transaction_read_only', 'off', false)",
        "select u&\"!0073et_config\" UESCAPE '!'('default_transaction_read_only', 'off', false)",
        "SELECT U&'\\0064' AS a",
        "select u&'!0064' uescape '!'",
    ] {
        assert!(refused(sql).contains("Unicode-escaped"), "{sql}");
    }
    assert!(f.opens().is_empty());
    // An ampersand elsewhere, and a plain string, still run.
    assert!(query(&f.state, pg, "SELECT 1 & 3, 'u & x'", ExportFormat::Csv, None).is_ok());
    assert_eq!(f.opens().len(), 1);
}

#[test]
fn an_agent_query_without_a_held_password_says_how_to_give_one() {
    let f = fake(Config::default());
    let error = query(&f.state, agent(pg(Auth::Password)), "SELECT 1", ExportFormat::Csv, None).unwrap_err();
    assert!(error.contains("Connect to it once in a Database pane"), "{error}");
    let stored = |_: &str| Some("from-store".to_string());
    agent_query::run_agent_query(&f.state, agent(pg(Auth::Password)), "SELECT 1", ExportFormat::Csv, None, 10, None, stored, None)
        .unwrap();
    assert_eq!(f.credentials(), [some("pw:from-store")]);
}

#[test]
fn an_agent_names_a_connection_by_id_or_unique_name() {
    let file = serde_json::json!({ "connections": [
        { "id": "a1", "name": "Orders", "engine": "sqlite", "path": "a.db" },
        { "id": "b2", "name": "Dup", "engine": "sqlite", "path": "b.db" },
        { "id": "c3", "name": "Dup", "engine": "sqlite", "path": "c.db" },
        { "id": "Orders", "name": "Other", "engine": "sqlite", "path": "d.db" },
        { "id": "bad" }
    ] });
    let find = |c: &str| agent_query::find_connection(Some(&file), c, Vec::new);
    assert_eq!(find("a1").unwrap().name, "Orders");
    // An id wins over a name.
    assert_eq!(find("Orders").unwrap().id, "Orders");
    assert_eq!(find("Other").unwrap().id, "Orders");
    let ambiguous = find("Dup").unwrap_err();
    assert!(ambiguous.contains("b2, c3"), "{ambiguous}");
    assert!(find("bad").is_err());
    assert!(find("nothing").is_err());
    // Neither error repeats what was asked for, which could be a pasted connection string.
    assert!(!ambiguous.contains("Dup"), "{ambiguous}");
    let missing = find("Server=h;Password=hunter2").unwrap_err();
    assert!(!missing.contains("hunter2"), "{missing}");
    assert!(agent_query::find_connection(None, "a1", Vec::new).is_err());
}

struct ScanDir(std::path::PathBuf);

impl Drop for ScanDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scan_dir(name: &str) -> ScanDir {
    let dir = std::env::temp_dir().join(format!("bashboard-db-import-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("repo")).unwrap();
    std::fs::create_dir_all(dir.join("secrets")).unwrap();
    std::fs::write(
        dir.join("repo").join(".env"),
        "DATABASE_URL=postgres://me:hunter2-secret@db.example:5432/orders\n",
    )
    .unwrap();
    ScanDir(dir)
}

#[test]
fn an_import_scan_without_register_holds_nothing() {
    let dir = scan_dir("list");
    let proposals = Proposals::default();
    let views = import_scan(&proposals, &dir.0.join("repo"), Some(&dir.0.join("secrets")), false);
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].proposal_id, "");
    assert!(views[0].password_found);
    assert_eq!(views[0].source.as_deref(), Some(".env"));
    assert_eq!(views[0].draft.host.as_deref(), Some("db.example"));
    assert!(!serde_json::to_string(&views).unwrap().contains("hunter2"));
    assert!(proposals.pending().is_empty());
}

#[test]
fn an_import_scan_with_register_holds_each_candidate_as_a_proposal() {
    let dir = scan_dir("register");
    let proposals = Proposals::default();
    let views = import_scan(&proposals, &dir.0.join("repo"), Some(&dir.0.join("secrets")), true);
    assert_eq!(views.len(), 1);
    assert!(!views[0].proposal_id.is_empty());
    assert_eq!(proposals.pending(), views);
    let peek = proposals.peek(&views[0].proposal_id).unwrap();
    assert_eq!(peek.password.map(|p| p.expose()).as_deref(), Some("hunter2-secret"));
    assert!(import_scan(&proposals, &dir.0.join("missing"), None, true).is_empty());
}

#[test]
fn a_typed_connection_string_is_held_as_a_proposal_with_its_password_kept_back() {
    let proposals = Proposals::default();
    let view = propose_string(
        &proposals,
        "Host=db.example;Database=app;Username=me;Password=hunter2-secret",
        None,
    )
    .unwrap();
    assert!(!view.proposal_id.is_empty());
    assert!(view.password_found);
    assert_eq!(view.draft.host.as_deref(), Some("db.example"));
    assert!(!serde_json::to_string(&view).unwrap().contains("hunter2"));
    let peek = proposals.peek(&view.proposal_id).unwrap();
    assert_eq!(peek.password.map(|p| p.expose()).as_deref(), Some("hunter2-secret"));
}

#[test]
fn an_ambiguous_typed_string_takes_the_engine_hint_and_a_bad_one_holds_nothing() {
    let proposals = Proposals::default();
    let view = propose_string(
        &proposals,
        "Server=db;Database=app;User Id=me",
        Some(crate::database::Engine::Postgres),
    )
    .unwrap();
    assert!(view.engine_guessed);
    assert_eq!(view.draft.engine, crate::database::Engine::Postgres);
    assert!(propose_string(&proposals, "   ", None).is_err());
    assert_eq!(proposals.pending().len(), 1);
}

type Recorded = Arc<Mutex<Vec<(String, HistoryEntry)>>>;

fn history_sink() -> (history::Persist, Recorded) {
    let seen: Recorded = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    (Arc::new(move |id, entry| sink.lock_or_recover().push((id.to_string(), entry))), seen)
}

#[test]
fn a_pane_run_is_recorded_once_across_a_fetch_more() {
    let f = fake(Config::default());
    assert_eq!(f.state.history_target("a"), None);
    f.state.connect("a", pg(Auth::None), None, Some("sales".into()), no_store).unwrap();
    let (connection_id, database) = f.state.history_target("a").unwrap();
    assert_eq!((connection_id.as_str(), database.as_deref()), ("c", Some("sales")));
    let (persist, seen) = history_sink();
    let recorder = Recorder::new(persist, &connection_id, Source::Pane, "select 1", database).unwrap();
    let (emit, rx) = emitter();
    let run = f.state.run("a", "select 1".into(), OPTIONS, None, recorder.wrap(emit)).unwrap();
    until_done(&rx);
    f.state.fetch_more(&run, 0, 10, None).unwrap();
    until_done(&rx);
    let seen = seen.lock_or_recover();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].1.database.as_deref(), Some("sales"));
}

#[test]
fn agent_queries_are_recorded_unless_refused_before_the_run() {
    let db = AgentDb::new("history");
    let state = DatabaseState::default();
    let (persist, seen) = history_sink();
    let run = |record: ConnectionRecord, sql: &str| {
        agent_query::run_agent_query(&state, record, sql, ExportFormat::Csv, None, 1000, None, no_store, Some(persist.clone()))
    };
    run(db.record(), "SELECT a FROM t; SELECT a FROM t WHERE a = 1").unwrap();
    run(db.record(), "DELETE FROM t").unwrap();
    run(sqlite_file(&db.0), "SELECT 1").unwrap_err();
    let pg_agent = agent(pg(Auth::None));
    run(pg_agent, "DELETE FROM t").unwrap_err();
    let seen = seen.lock_or_recover();
    let summary: Vec<_> = seen.iter().map(|(_, e)| (e.source, e.rows, e.error.is_some())).collect();
    assert_eq!(
        summary,
        [(Source::Agent, Some(4), false), (Source::Agent, None, true), (Source::Agent, None, true)]
    );
    assert!(seen[2].1.error.as_deref().unwrap().contains("can only read"));
}

/// 3,000 numbered rows; with `limit` 100 the cursor stays open after the run.
const THREE_THOUSAND: &str =
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 3000) SELECT x FROM c";

/// An empty SQLite file and an output folder, both removed on drop.
struct ExportAllDir(std::path::PathBuf);

impl ExportAllDir {
    fn new(name: &str) -> ExportAllDir {
        let dir = std::env::temp_dir().join(format!("bashboard-db-export-all-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        rusqlite::Connection::open(dir.join("db.sqlite")).unwrap();
        ExportAllDir(dir)
    }
    /// A state with pane `p` connected and `THREE_THOUSAND` run with `max_rows`, and the run's id.
    fn run(&self, max_rows: usize) -> (DatabaseState, String) {
        let state = DatabaseState::default();
        state.connect("p", sqlite_file(&self.0.join("db.sqlite")), None, None, no_store).unwrap();
        let (emit, rx) = emitter();
        let options = RunOptions { limit: 100, max_rows };
        let run = state.run("p", THREE_THOUSAND.into(), options, None, emit).unwrap();
        assert!(until_done(&rx).contains(&RunEvent::ResultEnd { result_index: 0, row_count: 100, more: true }));
        (state, run)
    }
    fn target(&self, name: &str) -> std::path::PathBuf {
        self.0.join(name)
    }
    /// Asserts neither `name` nor its `.partial` exists.
    fn assert_no_file(&self, name: &str) {
        assert!(!self.target(name).exists(), "{name} exists");
        assert!(!self.target(&format!("{name}.partial")).exists(), "{name}.partial exists");
    }
}

impl Drop for ExportAllDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn export_all_writes_kept_and_drained_rows_then_the_closed_cursor_refuses() {
    let dir = ExportAllDir::new("whole");
    let (state, run) = dir.run(500);
    let reports = Arc::new(Mutex::new(Vec::new()));
    let seen = reports.clone();
    let target = dir.target("out.csv");
    let (rows, cancelled) = state
        .export_all(&run, 0, ExportFormat::Csv, None, &target, move |n| seen.lock_or_recover().push(n))
        .unwrap();
    assert_eq!((rows, cancelled), (3000, false));
    let expected: Vec<String> = std::iter::once("x".to_string()).chain((1..=3000).map(|n| n.to_string())).collect();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), expected.join("\r\n"));
    assert!(!dir.target("out.csv.partial").exists());
    // The first drained row reports at once; the kept 100 come before it.
    assert_eq!(reports.lock_or_recover().first(), Some(&101));

    // The drain closed the cursor, so a second export has nothing open to read.
    let error = state.export_all(&run, 0, ExportFormat::Csv, None, &dir.target("again.csv"), |_| {}).unwrap_err();
    assert_eq!(error, "Result 1 is no longer open; run the query again.");
    dir.assert_no_file("again.csv");
    state.disconnect("p");
}

#[test]
fn export_all_cancelled_mid_drain_deletes_the_partial_file() {
    let dir = ExportAllDir::new("cancel");
    let (state, run) = dir.run(500);
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (started_tx, release_rx) = (Mutex::new(started_tx), Mutex::new(release_rx));
    let outcome = std::thread::scope(|scope| {
        let export = scope.spawn(|| {
            state.export_all(&run, 0, ExportFormat::Csv, None, &dir.target("out.csv"), move |_| {
                // The first report holds the drain between two rows until the test has cancelled.
                let _ = started_tx.lock_or_recover().send(());
                let _ = release_rx.lock_or_recover().recv();
            })
        });
        started_rx.recv_timeout(Duration::from_secs(20)).expect("the drain started");
        assert!(dir.target("out.csv.partial").exists());
        // Another export of the pane is refused while this one runs, before any file is made.
        let busy = state.export_all(&run, 0, ExportFormat::Csv, None, &dir.target("second.csv"), |_| {});
        assert!(busy.unwrap_err().starts_with("Wait for the running query"));
        dir.assert_no_file("second.csv");
        state.cancel(&run);
        drop(release_tx);
        export.join().unwrap()
    });
    let (rows, cancelled) = outcome.unwrap();
    assert!(cancelled);
    assert!(rows < 3000, "{rows}");
    dir.assert_no_file("out.csv");
    state.disconnect("p");
}

#[test]
fn export_all_refuses_a_cursor_read_past_the_kept_rows_and_an_unknown_run() {
    let dir = ExportAllDir::new("refuse");
    let (state, run) = dir.run(150);
    let gone = state.export_all("run-unknown", 0, ExportFormat::Csv, None, &dir.target("unknown.csv"), |_| {});
    assert!(gone.is_err());
    dir.assert_no_file("unknown.csv");
    state.fetch_more(&run, 0, 100, None).unwrap();
    let error = loop {
        // The fetch is queued on the session's thread; once it ends the export is let through.
        match state.export_all(&run, 0, ExportFormat::Csv, None, &dir.target("out.csv"), |_| {}) {
            Err(e) if e.starts_with("Wait for the running query") => std::thread::yield_now(),
            other => break other.unwrap_err(),
        }
    };
    assert_eq!(error, "Rows past database.maxRows were not kept; run the query again to save all rows.");
    dir.assert_no_file("out.csv");
    state.disconnect("p");
}

#[test]
fn export_all_is_refused_while_a_fetch_is_in_flight() {
    let dir = ExportAllDir::new("busy");
    let (state, _) = dir.run(500);
    // Re-run with an emitter that can hold the session's thread inside a fetch's first event.
    let (tx, rx) = mpsc::channel();
    let gate: Arc<Mutex<Option<mpsc::Receiver<()>>>> = Arc::new(Mutex::new(None));
    let held = gate.clone();
    let tx = Mutex::new(tx);
    let emit: Emit = Arc::new(move |event| {
        let _ = tx.lock_or_recover().send(event);
        if let Some(release) = held.lock_or_recover().take() {
            let _ = release.recv();
        }
    });
    let run = state.run("p", THREE_THOUSAND.into(), RunOptions { limit: 100, max_rows: 500 }, None, emit).unwrap();
    until_done(&rx);
    let (release_tx, release_rx) = mpsc::channel();
    *gate.lock_or_recover() = Some(release_rx);
    state.fetch_more(&run, 0, 100, None).unwrap();
    // The fetch's first event arrives while the gate holds the session's thread.
    rx.recv_timeout(Duration::from_secs(20)).expect("the fetch started");
    let busy = state.export_all(&run, 0, ExportFormat::Csv, None, &dir.target("out.csv"), |_| {});
    assert!(busy.unwrap_err().starts_with("Wait for the running query"));
    dir.assert_no_file("out.csv");
    release_tx.send(()).unwrap();
    until_done(&rx);
    let (rows, cancelled) =
        state.export_all(&run, 0, ExportFormat::Csv, None, &dir.target("out.csv"), |_| {}).unwrap();
    assert_eq!((rows, cancelled), (3000, false));
    state.disconnect("p");
}
