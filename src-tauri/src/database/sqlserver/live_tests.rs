//! Tests against a real SQL Server, ignored by default so `cargo test` needs no server. Run them
//! with `cargo test sqlserver -- --ignored` and `BASHBOARD_TEST_MSSQL` set to
//! `host,port,user,password` (the password is everything after the third comma), for example a
//! throwaway `mcr.microsoft.com/mssql/server:2022-latest` container on port 1444:
//! `127.0.0.1,1444,sa,<its MSSQL_SA_PASSWORD>`. They connect with `trustServerCertificate`, as
//! the container's certificate is self-signed. Windows authentication needs a domain or a local
//! Windows login on the server, which a Linux container lacks, so it is covered only by the unit
//! test of the connect plan.

use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::json;

use super::super::{Cell, ConnectionRecord, Credential, EventSink, RunEvent, RunOptions, SchemaKind, Secret, Session};

const OPTIONS: RunOptions = RunOptions { limit: 1000, max_rows: 100_000 };

fn settings() -> (String, u16, String, String) {
    let value = std::env::var("BASHBOARD_TEST_MSSQL").expect("BASHBOARD_TEST_MSSQL is host,port,user,password");
    let mut parts = value.splitn(4, ',');
    let mut next = || parts.next().expect("BASHBOARD_TEST_MSSQL is host,port,user,password").to_string();
    let (host, port, user, password) = (next(), next(), next(), next());
    (host, port.parse().expect("a port number"), user, password)
}

fn record() -> ConnectionRecord {
    let (host, port, user, _) = settings();
    serde_json::from_value(json!({
        "id": "live", "name": "Live", "engine": "sqlserver", "host": host, "port": port, "user": user,
        "database": "master", "tls": { "trustServerCertificate": true }
    }))
    .unwrap()
}

fn connect() -> Box<dyn Session> {
    let password = settings().3;
    super::open(&record(), Some(Credential::Password(Secret::new(password))), None).expect("connect")
}

fn sink() -> (EventSink, Receiver<RunEvent>) {
    let (tx, rx) = mpsc::channel();
    (Box::new(move |event| drop(tx.send(event))), rx)
}

fn collect(rx: Receiver<RunEvent>) -> Vec<RunEvent> {
    let mut events = Vec::new();
    while let Ok(event) = rx.recv_timeout(Duration::from_secs(60)) {
        let done = matches!(event, RunEvent::Done { .. });
        events.push(event);
        if done {
            return events;
        }
    }
    panic!("no done event: {events:?}");
}

fn run_with(session: &dyn Session, sql: &str, options: RunOptions) -> Vec<RunEvent> {
    let (sink, rx) = sink();
    session.run(sql.to_string(), options, sink).expect("run");
    collect(rx)
}

fn run(session: &dyn Session, sql: &str) -> Vec<RunEvent> {
    run_with(session, sql, OPTIONS)
}

fn fetch(session: &dyn Session, index: usize, limit: usize) -> Vec<RunEvent> {
    let (sink, rx) = sink();
    session.fetch_more(index, limit, sink).expect("fetch");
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

fn messages(events: &[RunEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::Message { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn ends(events: &[RunEvent]) -> Vec<(usize, u64, bool)> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::ResultEnd { result_index, row_count, more } => Some((*result_index, *row_count, *more)),
            _ => None,
        })
        .collect()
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

fn done(events: &[RunEvent]) -> (bool, bool) {
    match events.last() {
        Some(RunEvent::Done { in_transaction, cancelled, .. }) => (*in_transaction, *cancelled),
        other => panic!("last event is not done: {other:?}"),
    }
}

fn text(s: &str) -> Cell {
    Cell::Text(s.into())
}

#[test]
#[ignore = "needs BASHBOARD_TEST_MSSQL"]
fn connects_and_converts_each_type() {
    let session = connect();
    let info = session.info();
    assert!(info.server_version.starts_with("SQL Server "), "{}", info.server_version);
    assert_eq!(info.database, "master");
    assert!(info.databases && !info.read_only_enforced);

    let events = run(
        &*session,
        "SELECT CAST(9007199254740993 AS bigint) AS big, CAST(42 AS bigint) AS small, \
         CAST(-0.0050 AS decimal(10,4)) AS dec, CAST(922337203685.4775 AS money) AS m, \
         CAST('2024-02-29T12:34:56.1234567' AS datetime2) AS dt2, \
         CAST('2024-02-29T12:34:56.1234567+05:30' AS datetimeoffset) AS dto, \
         CAST('2024-01-02T03:04:05.007' AS datetime) AS dt, CAST('2024-01-02' AS date) AS d, \
         CAST('13:14:15' AS time(0)) AS t, CAST('6F9619FF-8B86-D011-B42D-00C04FC964FF' AS uniqueidentifier) AS g, \
         CAST(0xDEAD AS varbinary(10)) AS b, CAST(1 AS bit) AS bit, NULL AS n, N'é' AS s, CAST(1.5 AS float) AS f",
    );
    assert!(errors(&events).is_empty(), "{events:?}");
    let columns = events.iter().find_map(|e| match e {
        RunEvent::ResultStart { columns, .. } => Some(columns.clone()),
        _ => None,
    });
    let types: Vec<String> = columns.unwrap().into_iter().map(|c| c.type_name).collect();
    assert_eq!(&types[..4], ["bigint", "bigint", "decimal", "money"]);
    assert_eq!(
        rows_of(&events, 0),
        vec![vec![
            text("9007199254740993"),
            Cell::Number(42.0),
            text("-0.0050"),
            text("922337203685.4775"),
            text("2024-02-29T12:34:56.1234567"),
            text("2024-02-29T12:34:56.1234567+05:30"),
            text("2024-01-02T03:04:05.007"),
            text("2024-01-02"),
            text("13:14:15"),
            text("6F9619FF-8B86-D011-B42D-00C04FC964FF"),
            Cell::Cut(crate::database::CutValue { cut: "dead".into(), full_length: 2, binary: true }),
            Cell::Bool(true),
            Cell::Null,
            text("é"),
            Cell::Number(1.5),
        ]]
    );
}

#[test]
#[ignore = "needs BASHBOARD_TEST_MSSQL"]
fn go_batches_repeat_print_messages_and_temp_tables_last() {
    let session = connect();
    let events = run(
        &*session,
        "PRINT 'hello'\nGO 2\nCREATE TABLE #t (a int)\nINSERT INTO #t VALUES (1), (2), (3)\nUPDATE #t SET a = a WHERE a = 1\nSELECT a FROM #t ORDER BY a",
    );
    assert!(errors(&events).is_empty(), "{events:?}");
    assert_eq!(messages(&events), vec!["hello", "hello", "3 rows affected", "1 row affected"]);
    assert_eq!(rows_of(&events, 0), vec![vec![Cell::Number(1.0)], vec![Cell::Number(2.0)], vec![Cell::Number(3.0)]]);
    assert_eq!(ends(&events), vec![(0, 3, false)]);
    // The temp table carries over to the next run on the same session.
    let events = run(&*session, "SELECT COUNT(*) FROM #t");
    assert_eq!(rows_of(&events, 0), vec![vec![Cell::Number(3.0)]]);
}

const SERIES: &str = "SELECT TOP (25) ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS n FROM sys.all_objects";

#[test]
#[ignore = "needs BASHBOARD_TEST_MSSQL"]
fn stops_at_the_limit_and_fetches_more_to_the_end() {
    let session = connect();
    let options = RunOptions { limit: 10, max_rows: 100 };
    let events = run_with(&*session, SERIES, options);
    assert_eq!(ends(&events), vec![(0, 10, true)]);
    assert_eq!(rows_of(&events, 0).len(), 10);
    let more = fetch(&*session, 0, 10);
    assert_eq!(ends(&more), vec![(0, 20, true)]);
    assert_eq!(rows_of(&more, 0)[0], vec![Cell::Number(11.0)]);
    let last = fetch(&*session, 0, 10);
    assert_eq!(ends(&last), vec![(0, 25, false)]);
    assert_eq!(rows_of(&last, 0).len(), 5);
    let gone = fetch(&*session, 0, 10);
    assert!(errors(&gone)[0].0.contains("no longer open"), "{gone:?}");
    // Every kept row is there for export.
    assert_eq!(session.result_snapshot(0).unwrap().rows.len(), 25);
    // The session is usable after the held stream ends.
    assert_eq!(rows_of(&run(&*session, "SELECT 7"), 0), vec![vec![Cell::Number(7.0)]]);
}

#[test]
#[ignore = "needs BASHBOARD_TEST_MSSQL"]
fn a_limited_result_before_another_batch_ends_and_the_script_goes_on() {
    let session = connect();
    let events = run_with(&*session, &format!("{SERIES}\nGO\nSELECT 'after'"), RunOptions { limit: 10, max_rows: 100 });
    assert_eq!(ends(&events), vec![(0, 10, false), (1, 1, false)]);
    assert!(messages(&events)[0].contains("only a script's last result can fetch more"), "{events:?}");
    assert_eq!(rows_of(&events, 1), vec![vec![text("after")]]);
    // A held result is dropped by the next run, which still works.
    run_with(&*session, SERIES, RunOptions { limit: 5, max_rows: 100 });
    assert_eq!(rows_of(&run(&*session, "SELECT 1"), 0), vec![vec![Cell::Number(1.0)]]);
}

#[test]
#[ignore = "needs BASHBOARD_TEST_MSSQL"]
fn an_error_offset_points_at_its_line_in_the_second_batch() {
    let session = connect();
    let sql = "SELECT 1\nGO\nSELECT 2\n  SELECT * FROM no_such_table\nSELECT 3";
    let events = run(&*session, sql);
    let errs = errors(&events);
    assert_eq!(errs.len(), 1, "{events:?}");
    let (message, code, offset) = &errs[0];
    assert!(message.contains("no_such_table"), "{message}");
    assert_eq!(code.as_deref(), Some("208"));
    assert_eq!(*offset, Some(sql.find("SELECT * FROM").unwrap()));
    // The script stops at the failed batch, and the session stays usable.
    assert_eq!(rows_of(&run(&*session, "SELECT 1"), 0), vec![vec![Cell::Number(1.0)]]);
}

#[test]
#[ignore = "needs BASHBOARD_TEST_MSSQL"]
fn cancel_closes_the_session_and_a_new_one_connects() {
    let session = connect();
    let (waiting, rx) = sink();
    session.run("WAITFOR DELAY '00:01:00'".into(), OPTIONS, waiting).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let started = std::time::Instant::now();
    session.interrupter().interrupt();
    let events = collect(rx);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(done(&events), (false, true));
    let (late_run, _rx) = sink();
    assert!(session.run("SELECT 1".into(), OPTIONS, late_run).is_err());
    let (late_fetch, _rx) = sink();
    assert!(session.fetch_more(0, 10, late_fetch).is_err());
    let again = connect();
    assert_eq!(rows_of(&run(&*again, "SELECT 1"), 0), vec![vec![Cell::Number(1.0)]]);
}

#[test]
#[ignore = "needs BASHBOARD_TEST_MSSQL"]
fn reports_an_open_transaction() {
    let session = connect();
    assert_eq!(done(&run(&*session, "BEGIN TRAN")), (true, false));
    assert!(session.in_transaction());
    assert_eq!(done(&run(&*session, "ROLLBACK")), (false, false));
    assert!(!session.in_transaction());
}

#[test]
#[ignore = "needs BASHBOARD_TEST_MSSQL"]
fn switches_database_with_use() {
    let session = connect();
    session.switch_database("tempdb").unwrap();
    assert_eq!(session.info().database, "tempdb");
    assert!(session.switch_database("no_such_database_here").is_err());
    run(&*session, "USE master");
    assert_eq!(session.info().database, "master");
}

#[test]
#[ignore = "needs BASHBOARD_TEST_MSSQL"]
fn snapshot_restores_cut_values_whole() {
    let session = connect();
    let events = run(
        &*session,
        "SELECT REPLICATE(CAST(N'x' AS nvarchar(max)), 70000) AS t, \
         CAST(REPLICATE(CAST(0xAB AS varbinary(max)), 300) AS varbinary(max)) AS b",
    );
    assert!(matches!(&rows_of(&events, 0)[0][0], Cell::Cut(c) if !c.binary && c.full_length == 70000));
    let snapshot = session.result_snapshot(0).unwrap();
    assert_eq!(snapshot.rows[0][0], crate::database::FullCell::Text("x".repeat(70000)));
    assert_eq!(snapshot.rows[0][1], crate::database::FullCell::Binary(vec![0xab; 300]));
    assert_eq!(session.cell_value(0, 0, 0).unwrap().text.unwrap().len(), 70000);
}

#[test]
#[ignore = "needs BASHBOARD_TEST_MSSQL"]
fn a_wrong_password_is_an_auth_failure() {
    let error = super::open(&record(), Some(Credential::Password(Secret::new("wrong".into()))), None)
        .err()
        .unwrap();
    assert!(super::is_auth_failure(&error), "{error}");
    assert!(!error.contains("wrong"), "{error}");
}

#[test]
#[ignore = "needs BASHBOARD_TEST_MSSQL"]
fn schema_tree_reaches_columns_and_indexes() {
    let session = connect();
    let setup = "IF DB_ID('bb_schema_test') IS NULL CREATE DATABASE bb_schema_test\nGO\nUSE bb_schema_test\nGO\n\
                 IF OBJECT_ID('dbo.t') IS NULL CREATE TABLE dbo.t (a int NOT NULL, b int NOT NULL, c nvarchar(20) NULL, \
                 d decimal(9,2) NULL, CONSTRAINT pk_t PRIMARY KEY (a, b))\nGO\n\
                 IF INDEXPROPERTY(OBJECT_ID('dbo.t'), 'ix_c', 'IndexID') IS NULL CREATE INDEX ix_c ON dbo.t (c, d)\nGO\n\
                 IF OBJECT_ID('dbo.v') IS NULL EXEC('CREATE VIEW dbo.v AS SELECT a FROM dbo.t')\nGO\nUSE master";
    let events = run(&*session, setup);
    assert!(errors(&events).is_empty(), "{events:?}");

    let path = |parts: &[&str]| parts.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let names = |nodes: &[crate::database::SchemaNode]| nodes.iter().map(|n| n.name.clone()).collect::<Vec<_>>();
    let root = session.schema(&[]).unwrap();
    assert!(root.iter().any(|n| n.name == "bb_schema_test" && n.kind == SchemaKind::Database));
    // From master, so the catalog is read with a database prefix.
    assert!(names(&session.schema(&path(&["bb_schema_test"])).unwrap()).contains(&"dbo".to_string()));
    assert_eq!(names(&session.schema(&path(&["bb_schema_test", "dbo"])).unwrap()), ["Tables", "Views", "Procedures"]);
    assert_eq!(names(&session.schema(&path(&["bb_schema_test", "dbo", "Tables"])).unwrap()), ["t"]);
    assert_eq!(names(&session.schema(&path(&["bb_schema_test", "dbo", "Views"])).unwrap()), ["v"]);
    let columns = session.schema(&path(&["bb_schema_test", "dbo", "Tables", "t"])).unwrap();
    let summary: Vec<_> = columns
        .iter()
        .map(|c| (c.name.as_str(), c.kind, c.detail.as_deref(), c.primary_key, c.nullable))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("a", SchemaKind::Column, Some("int"), true, Some(false)),
            ("b", SchemaKind::Column, Some("int"), true, Some(false)),
            ("c", SchemaKind::Column, Some("nvarchar(20)"), false, Some(true)),
            ("d", SchemaKind::Column, Some("decimal(9,2)"), false, Some(true)),
            ("Indexes", SchemaKind::Folder, None, false, None),
        ]
    );
    let indexes = session.schema(&path(&["bb_schema_test", "dbo", "Tables", "t", "Indexes"])).unwrap();
    let summary: Vec<_> = indexes.iter().map(|i| (i.name.as_str(), i.detail.as_deref())).collect();
    assert_eq!(summary, vec![("ix_c", Some("c, d")), ("pk_t", Some("a, b"))]);
    // In the database itself, the catalog is read without a prefix.
    session.switch_database("bb_schema_test").unwrap();
    assert_eq!(names(&session.schema(&path(&["bb_schema_test", "dbo", "Tables"])).unwrap()), ["t"]);
    // A server-refused level degrades to empty; a path the tree lacks is an error.
    assert!(session.schema(&path(&["no_such_db", "dbo", "Tables"])).unwrap().is_empty());
    assert!(session.schema(&path(&["bb_schema_test", "dbo", "Nope"])).is_err());
}

fn drain(session: &dyn Session, index: usize) -> (Vec<Vec<crate::database::FullCell>>, Vec<RunEvent>) {
    let rows = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let into = rows.clone();
    let (sink, rx) = sink();
    session
        .drain(
            index,
            Box::new(move |row| {
                into.lock().unwrap().push(row);
                Ok(())
            }),
            sink,
        )
        .expect("drain");
    let events = collect(rx);
    let rows = std::mem::take(&mut *rows.lock().unwrap());
    (rows, events)
}

#[test]
#[ignore = "needs BASHBOARD_TEST_MSSQL"]
fn drains_a_long_result_whole_and_stops_at_its_end() {
    use crate::database::FullCell;
    let session = connect();
    // A later result in the same batch must not be started by the drain.
    // One long value checks the cut is undone without holding 250,000 of them in memory.
    let sql = "SELECT n, CASE WHEN n = 11 THEN REPLICATE(CAST(N'x' AS nvarchar(max)), 70000) END AS t \
               FROM (SELECT TOP (250000) ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS n \
               FROM sys.all_objects a CROSS JOIN sys.all_objects b) s ORDER BY n; SELECT 'after'";
    let events = run_with(&*session, sql, RunOptions { limit: 10, max_rows: 100 });
    assert_eq!(ends(&events), vec![(0, 10, true)]);
    let (rows, events) = drain(&*session, 0);
    assert!(errors(&events).is_empty(), "{events:?}");
    assert!(
        events.iter().all(|e| !matches!(e, RunEvent::Rows { .. } | RunEvent::ResultStart { .. } | RunEvent::ResultEnd { .. })),
        "{events:?}"
    );
    assert_eq!(done(&events), (false, false));
    assert_eq!(rows.len(), 250_000 - 10);
    assert_eq!(rows[0][0], FullCell::Number(11.0));
    assert_eq!(rows.last().unwrap()[0], FullCell::Number(250_000.0));
    assert_eq!(rows[0][1], FullCell::Text("x".repeat(70000)));
    assert_eq!(rows[1][1], FullCell::Null);
    // Nothing was kept past the run's rows, and the cursor is closed.
    assert_eq!(session.result_snapshot(0).unwrap().rows.len(), 10);
    assert!(session.result_snapshot(1).is_none());
    assert!(errors(&fetch(&*session, 0, 10))[0].0.contains("no longer open"));
    assert_eq!(rows_of(&run(&*session, "SELECT 1"), 0), vec![vec![Cell::Number(1.0)]]);
}

#[test]
#[ignore = "needs BASHBOARD_TEST_MSSQL"]
fn drain_refuses_rows_past_max_rows_and_a_sink_error_keeps_the_session() {
    let session = connect();
    run_with(&*session, SERIES, RunOptions { limit: 5, max_rows: 5 });
    fetch(&*session, 0, 5);
    let (rows, events) = drain(&*session, 0);
    assert!(rows.is_empty());
    assert_eq!(errors(&events)[0].0, "Rows past database.maxRows were not kept; run the query again to save all rows.");
    assert!(errors(&fetch(&*session, 0, 5))[0].0.contains("no longer open"));
    assert!(errors(&drain(&*session, 0).1)[0].0.contains("no longer open"));

    run_with(&*session, &format!("BEGIN TRANSACTION; {SERIES}"), RunOptions { limit: 5, max_rows: 100 });
    let (sink, rx) = sink();
    session.drain(0, Box::new(|_| Err("The disk is full.".into())), sink).expect("drain");
    let events = collect(rx);
    assert_eq!(errors(&events)[0].0, "The disk is full.");
    assert_eq!(done(&events), (true, false));
    // The connection and its transaction survive the abandoned stream.
    assert_eq!(rows_of(&run(&*session, "SELECT @@TRANCOUNT"), 0), vec![vec![Cell::Number(1.0)]]);
    run(&*session, "ROLLBACK");
}
