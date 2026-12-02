//! Tests against a live server, ignored by default. `BASHBOARD_TEST_PG` names it as
//! `host:port:user:password:database`, for example `127.0.0.1:5432:postgres:secret:postgres`
//! for `docker run -e POSTGRES_PASSWORD=secret -p 127.0.0.1:5432:5432 postgres:17`. Run with
//! `cargo test database -- --ignored`.

use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use super::super::{
    Auth, Cell, ConnectionRecord, Credential, Engine, EventSink, FullCell, RunEvent, RunOptions,
    SchemaKind, Secret, Session, Tls, TlsMode,
};

fn settings() -> (ConnectionRecord, String) {
    let value = std::env::var("BASHBOARD_TEST_PG")
        .expect("set BASHBOARD_TEST_PG=host:port:user:password:database");
    let parts: Vec<&str> = value.splitn(5, ':').collect();
    assert_eq!(
        parts.len(),
        5,
        "BASHBOARD_TEST_PG is host:port:user:password:database"
    );
    let record = ConnectionRecord {
        id: "pg-test".into(),
        name: "pg test".into(),
        engine: Engine::Postgres,
        host: Some(parts[0].into()),
        port: Some(parts[1].parse().expect("port")),
        database: Some(parts[4].into()),
        user: Some(parts[2].into()),
        path: None,
        auth: Some(Auth::Password),
        token_command: None,
        save_password: false,
        tls: Some(Tls {
            mode: Some(TlsMode::Disable),
            ca_file: None,
            trust_server_certificate: false,
        }),
        read_only: false,
        agent_access: false,
        tag: Default::default(),
        color: None,
    };
    (record, parts[3].to_string())
}

fn open_with(record: &ConnectionRecord, password: &str) -> Result<Box<dyn Session>, String> {
    super::open(
        record,
        Some(Credential::Password(Secret::new(password.into()))),
        None,
    )
}

fn session() -> Box<dyn Session> {
    let (record, password) = settings();
    open_with(&record, &password).expect("connect")
}

const OPTIONS: RunOptions = RunOptions {
    limit: 1000,
    max_rows: 10_000,
};

fn events(start: impl FnOnce(EventSink) -> Result<(), String>) -> Vec<RunEvent> {
    let (tx, rx) = mpsc::channel();
    start(Box::new(move |e| {
        let _ = tx.send(e);
    }))
    .expect("submit");
    let mut out = Vec::new();
    loop {
        let event = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("an event before the timeout");
        let done = matches!(event, RunEvent::Done { .. });
        out.push(event);
        if done {
            return out;
        }
    }
}

fn run(session: &dyn Session, sql: &str, options: RunOptions) -> Vec<RunEvent> {
    events(|sink| session.run(sql.into(), options, sink))
}

fn rows(events: &[RunEvent], index: usize) -> Vec<Vec<Cell>> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::Rows { result_index, rows } if *result_index == index => Some(rows.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn errors(events: &[RunEvent]) -> Vec<&RunEvent> {
    events
        .iter()
        .filter(|e| matches!(e, RunEvent::Error { .. }))
        .collect()
}

fn text(s: &str) -> Cell {
    Cell::Text(s.into())
}

#[test]
#[ignore]
fn types_round_trip() {
    let s = session();
    let ev = run(
        &*s,
        "SELECT 42::int4, 9007199254740993::int8, 12345678901234567890.123456789::numeric, \
                12.34::money, true, NULL::text, 'hé'::text, DATE '2024-02-29', \
                TIMESTAMPTZ '2024-01-02 03:04:05.5+00', '6ba7b810-9dad-11d1-80b4-00c04fd430c8'::uuid, \
                '{\"a\": [1, 2]}'::jsonb, '\\x00ff'::bytea, ARRAY[1, NULL, 3], 1.5::float8, \
                'NaN'::float8, INTERVAL '1 day 2 hours', '10.0.0.0/8'::cidr, int4range(1, 5)",
        OPTIONS,
    );
    assert!(errors(&ev).is_empty(), "{ev:?}");
    let RunEvent::ResultStart { columns, .. } = &ev[0] else {
        panic!("{ev:?}")
    };
    assert_eq!(columns[1].type_name, "int8");
    assert!(columns[10].json && !columns[6].json);
    let row = &rows(&ev, 0)[0];
    assert_eq!(row[0], Cell::Number(42.0));
    assert_eq!(row[1], text("9007199254740993"));
    assert_eq!(row[2], text("12345678901234567890.123456789"));
    assert_eq!(row[3], text("12.34"));
    assert_eq!(row[4], Cell::Bool(true));
    assert_eq!(row[5], Cell::Null);
    assert_eq!(row[6], text("hé"));
    assert_eq!(row[7], text("2024-02-29"));
    assert_eq!(row[8], text("2024-01-02T03:04:05.5Z"));
    assert_eq!(row[9], text("6ba7b810-9dad-11d1-80b4-00c04fd430c8"));
    assert_eq!(row[10], text("{\"a\": [1, 2]}"));
    assert!(matches!(&row[11], Cell::Cut(c) if c.binary && c.cut == "00ff" && c.full_length == 2));
    assert_eq!(row[12], text("{1,NULL,3}"));
    assert_eq!(row[13], Cell::Number(1.5));
    assert_eq!(row[14], text("NaN"));
    assert_eq!(row[15], text("P1DT2H"));
    assert_eq!(row[16], text("10.0.0.0/8"));
    assert_eq!(row[17], text("[1,5)"));
    let snapshot = s.result_snapshot(0).unwrap();
    assert_eq!(
        snapshot.rows[0][11],
        super::super::FullCell::Binary(vec![0, 255])
    );
}

#[test]
#[ignore]
fn two_statements_give_two_results_and_a_count() {
    let s = session();
    let ev = run(
        &*s,
        "CREATE TEMP TABLE t (a int); INSERT INTO t VALUES (1), (2); SELECT 1 AS one; SELECT a FROM t ORDER BY a",
        OPTIONS,
    );
    assert!(errors(&ev).is_empty(), "{ev:?}");
    assert!(ev.contains(&RunEvent::Message {
        text: "2 rows affected".into()
    }));
    assert_eq!(rows(&ev, 0), vec![vec![Cell::Number(1.0)]]);
    assert_eq!(
        rows(&ev, 1),
        vec![vec![Cell::Number(1.0)], vec![Cell::Number(2.0)]]
    );
}

#[test]
#[ignore]
fn the_limit_holds_the_cursor_for_fetch_more_to_the_end() {
    let s = session();
    let limited = RunOptions {
        limit: 200,
        max_rows: 10_000,
    };
    let ev = run(&*s, "SELECT g FROM generate_series(1, 450) g", limited);
    assert!(
        ev.contains(&RunEvent::ResultEnd {
            result_index: 0,
            row_count: 200,
            more: true
        }),
        "{ev:?}"
    );
    assert!(!s.in_transaction());
    let ev = events(|sink| s.fetch_more(0, 200, sink));
    assert!(
        ev.contains(&RunEvent::ResultEnd {
            result_index: 0,
            row_count: 400,
            more: true
        }),
        "{ev:?}"
    );
    assert_eq!(rows(&ev, 0)[0], vec![Cell::Number(201.0)]);
    let ev = events(|sink| s.fetch_more(0, 200, sink));
    assert!(
        ev.contains(&RunEvent::ResultEnd {
            result_index: 0,
            row_count: 450,
            more: false
        }),
        "{ev:?}"
    );
    assert_eq!(rows(&ev, 0).len(), 50);
    let ev = events(|sink| s.fetch_more(0, 200, sink));
    assert_eq!(errors(&ev).len(), 1);

    // A result before the last stops at the limit and the script goes on.
    let ev = run(
        &*s,
        "SELECT g FROM generate_series(1, 450) g; SELECT 2",
        limited,
    );
    assert!(
        ev.contains(&RunEvent::ResultEnd {
            result_index: 0,
            row_count: 200,
            more: false
        }),
        "{ev:?}"
    );
    assert!(ev.iter().any(
        |e| matches!(e, RunEvent::Message { text } if text.contains("only a script's last result"))
    ));
    assert_eq!(rows(&ev, 1), vec![vec![Cell::Number(2.0)]]);

    // A new run closes a held cursor.
    run(&*s, "SELECT g FROM generate_series(1, 450) g", limited);
    let ev = run(&*s, "SELECT 3", limited);
    assert_eq!(rows(&ev, 0), vec![vec![Cell::Number(3.0)]]);
    assert!(!s.in_transaction());
}

#[test]
#[ignore]
fn notices_become_messages() {
    let s = session();
    let ev = run(
        &*s,
        "DO $$ BEGIN RAISE NOTICE 'hello %', 1; RAISE WARNING 'careful'; END $$; SELECT 1",
        OPTIONS,
    );
    let messages: Vec<&RunEvent> = ev
        .iter()
        .filter(|e| matches!(e, RunEvent::Message { .. }))
        .collect();
    assert_eq!(
        messages,
        vec![
            &RunEvent::Message {
                text: "NOTICE: hello 1".into()
            },
            &RunEvent::Message {
                text: "WARNING: careful".into()
            },
        ]
    );
    // The notices come before the next statement's result.
    let first_message = ev
        .iter()
        .position(|e| matches!(e, RunEvent::Message { .. }))
        .unwrap();
    let start = ev
        .iter()
        .position(|e| matches!(e, RunEvent::ResultStart { .. }))
        .unwrap();
    assert!(first_message < start);
}

#[test]
#[ignore]
fn an_error_in_the_second_statement_has_its_offset() {
    let s = session();
    let script = "SELECT 'é𝄞';\nSELECT a FROM no_such_table";
    let ev = run(&*s, script, OPTIONS);
    let expected = script.encode_utf16().count() - "no_such_table".len();
    match errors(&ev)[..] {
        [RunEvent::Error { code, offset, .. }] => {
            assert_eq!(code.as_deref(), Some("42P01"));
            assert_eq!(*offset, Some(expected));
        }
        _ => panic!("{ev:?}"),
    }
}

#[test]
#[ignore]
fn cancel_stops_a_long_query() {
    let s = session();
    let interrupter = s.interrupter();
    let (tx, rx) = mpsc::channel();
    s.run(
        "SELECT pg_sleep(60)".into(),
        OPTIONS,
        Box::new(move |e| {
            let _ = tx.send(e);
        }),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    interrupter.interrupt();
    let done = loop {
        match rx
            .recv_timeout(Duration::from_secs(10))
            .expect("done soon after the cancel")
        {
            RunEvent::Done { cancelled, .. } => break cancelled,
            RunEvent::Error { message, .. } => panic!("{message}"),
            _ => {}
        }
    };
    assert!(done);
    let ev = run(&*s, "SELECT 1", OPTIONS);
    assert_eq!(rows(&ev, 0), vec![vec![Cell::Number(1.0)]]);
}

#[test]
#[ignore]
fn read_only_refuses_an_insert() {
    let (mut record, password) = settings();
    let writer = open_with(&record, &password).unwrap();
    let ev = run(
        &*writer,
        "CREATE TABLE IF NOT EXISTS bb_read_only (a int)",
        OPTIONS,
    );
    assert!(errors(&ev).is_empty(), "{ev:?}");
    record.read_only = true;
    let reader = open_with(&record, &password).unwrap();
    assert!(!reader.info().read_only_enforced);
    let ev = run(&*reader, "INSERT INTO bb_read_only VALUES (1)", OPTIONS);
    match errors(&ev)[..] {
        [RunEvent::Error { code, .. }] => assert_eq!(code.as_deref(), Some("25006")),
        _ => panic!("{ev:?}"),
    }
    run(&*writer, "DROP TABLE bb_read_only", OPTIONS);
}

#[test]
#[ignore]
fn transactions_are_tracked_and_left_to_the_user() {
    let s = session();
    let ev = run(&*s, "BEGIN", OPTIONS);
    assert!(
        matches!(
            ev.last(),
            Some(RunEvent::Done {
                in_transaction: true,
                ..
            })
        ),
        "{ev:?}"
    );
    assert!(s.in_transaction());
    run(
        &*s,
        "CREATE TEMP TABLE tx (a int); INSERT INTO tx SELECT generate_series(1, 30)",
        OPTIONS,
    );
    // A held cursor inside the user's transaction leaves it open, with no stray warning.
    let limited = RunOptions {
        limit: 10,
        max_rows: 100,
    };
    let ev = run(&*s, "SELECT a FROM tx ORDER BY a", limited);
    assert!(
        !ev.iter().any(|e| matches!(e, RunEvent::Message { .. })),
        "{ev:?}"
    );
    assert!(ev.contains(&RunEvent::ResultEnd {
        result_index: 0,
        row_count: 10,
        more: true
    }));
    let ev = events(|sink| s.fetch_more(0, 100, sink));
    assert!(
        ev.contains(&RunEvent::ResultEnd {
            result_index: 0,
            row_count: 30,
            more: false
        }),
        "{ev:?}"
    );
    assert!(s.in_transaction());
    let ev = run(&*s, "SELECT count(*) FROM tx", OPTIONS);
    assert_eq!(rows(&ev, 0), vec![vec![Cell::Number(30.0)]]);
    // An error aborts the user's block, which stays open until they end it.
    run(&*s, "SELECT 1/0", OPTIONS);
    assert!(s.in_transaction());
    let ev = run(&*s, "ROLLBACK", OPTIONS);
    assert!(
        matches!(
            ev.last(),
            Some(RunEvent::Done {
                in_transaction: false,
                ..
            })
        ),
        "{ev:?}"
    );
}

#[test]
#[ignore]
fn the_schema_tree_reaches_columns_and_indexes() {
    let s = session();
    let ev = run(
        &*s,
        "DROP SCHEMA IF EXISTS bb_tree CASCADE; CREATE SCHEMA bb_tree; \
         CREATE TABLE bb_tree.t (a int, b text NOT NULL, c int, PRIMARY KEY (a, b)); \
         CREATE INDEX t_c ON bb_tree.t (c, a); CREATE VIEW bb_tree.v AS SELECT a FROM bb_tree.t; \
         CREATE MATERIALIZED VIEW bb_tree.m AS SELECT b FROM bb_tree.t; \
         CREATE FUNCTION bb_tree.f(x int) RETURNS int LANGUAGE sql AS 'SELECT x'",
        OPTIONS,
    );
    assert!(errors(&ev).is_empty(), "{ev:?}");
    let db = s.info().database;
    let p = |parts: &[&str]| -> Vec<String> {
        std::iter::once(db.clone())
            .chain(parts.iter().map(|p| p.to_string()))
            .collect()
    };
    let root = s.schema(&[]).unwrap();
    assert!(root
        .iter()
        .any(|n| n.name == db && n.kind == SchemaKind::Database && n.path == vec![db.clone()]));
    let schemas = s.schema(&p(&[])).unwrap();
    assert!(schemas
        .iter()
        .any(|n| n.name == "bb_tree" && n.kind == SchemaKind::Schema));
    assert!(!schemas.iter().any(|n| n.name == "pg_toast"));
    let folders: Vec<String> = s
        .schema(&p(&["bb_tree"]))
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(
        folders,
        ["Tables", "Views", "Materialized views", "Functions"]
    );
    let tables = s.schema(&p(&["bb_tree", "Tables"])).unwrap();
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].path, p(&["bb_tree", "Tables", "t"]));
    assert_eq!(
        s.schema(&p(&["bb_tree", "Views"])).unwrap()[0].kind,
        SchemaKind::View
    );
    assert_eq!(
        s.schema(&p(&["bb_tree", "Materialized views"])).unwrap()[0].kind,
        SchemaKind::Matview
    );
    let functions = s.schema(&p(&["bb_tree", "Functions"])).unwrap();
    assert_eq!(
        (functions[0].name.as_str(), functions[0].detail.as_deref()),
        ("f", Some("(x integer)"))
    );
    let columns = s.schema(&p(&["bb_tree", "Tables", "t"])).unwrap();
    let summary: Vec<(&str, SchemaKind, Option<&str>, bool, Option<bool>)> = columns
        .iter()
        .map(|n| {
            (
                n.name.as_str(),
                n.kind,
                n.detail.as_deref(),
                n.primary_key,
                n.nullable,
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("a", SchemaKind::Column, Some("integer"), true, Some(false)),
            ("b", SchemaKind::Column, Some("text"), true, Some(false)),
            ("c", SchemaKind::Column, Some("integer"), false, Some(true)),
            ("Indexes", SchemaKind::Folder, None, false, None),
        ]
    );
    let indexes = s
        .schema(&p(&["bb_tree", "Tables", "t", "Indexes"]))
        .unwrap();
    let details: Vec<(&str, Option<&str>)> = indexes
        .iter()
        .map(|n| (n.name.as_str(), n.detail.as_deref()))
        .collect();
    assert_eq!(
        details,
        vec![("t_c", Some("c, a")), ("t_pkey", Some("a, b"))]
    );
    assert!(s.schema(&["elsewhere".to_string()]).is_err());
    run(&*s, "DROP SCHEMA bb_tree CASCADE", OPTIONS);
}

#[test]
#[ignore]
fn a_wrong_password_names_its_sqlstate() {
    let (record, _) = settings();
    let error = open_with(&record, "not the password")
        .err()
        .expect("a refused login");
    assert!(error.contains("(28P01)"), "{error}");
}

#[test]
#[ignore]
fn a_dead_connection_fails_the_next_run_at_once() {
    let s = session();
    let ev = run(
        &*s,
        "SELECT pg_terminate_backend(pg_backend_pid())",
        OPTIONS,
    );
    assert!(!errors(&ev).is_empty(), "{ev:?}");
    // The connection task notices the closed socket shortly after the run ends.
    std::thread::sleep(Duration::from_millis(200));
    assert!(s.run("SELECT 1".into(), OPTIONS, Box::new(|_| {})).is_err());
}

#[test]
#[ignore]
fn prefer_falls_back_to_plain_and_require_does_not() {
    let (mut record, password) = settings();
    record.tls = Some(Tls {
        mode: Some(TlsMode::Prefer),
        ca_file: None,
        trust_server_certificate: false,
    });
    let s = open_with(&record, &password).expect("prefer connects to a server without TLS");
    assert_eq!(
        rows(&run(&*s, "SELECT 1", OPTIONS), 0),
        vec![vec![Cell::Number(1.0)]]
    );
    record.tls = Some(Tls {
        mode: Some(TlsMode::Require),
        ca_file: None,
        trust_server_certificate: false,
    });
    assert!(open_with(&record, &password).is_err());
}

#[test]
#[ignore]
fn a_write_past_the_limit_is_committed_not_held() {
    let s = session();
    let other = session();
    run(
        &*s,
        "DROP TABLE IF EXISTS bb_returning; CREATE TABLE bb_returning (a int)",
        OPTIONS,
    );
    let limited = RunOptions {
        limit: 5,
        max_rows: 100,
    };
    let ev = run(
        &*s,
        "INSERT INTO bb_returning SELECT generate_series(1, 20) RETURNING a",
        limited,
    );
    assert!(
        ev.contains(&RunEvent::ResultEnd {
            result_index: 0,
            row_count: 5,
            more: false
        }),
        "{ev:?}"
    );
    assert!(ev
        .iter()
        .any(|e| matches!(e, RunEvent::Message { text } if text.contains("may change data"))));
    assert!(!s.in_transaction());
    let ev = run(&*other, "SELECT count(*) FROM bb_returning", OPTIONS);
    assert_eq!(rows(&ev, 0), vec![vec![Cell::Number(20.0)]]);
    run(&*other, "DROP TABLE bb_returning", OPTIONS);
}

#[test]
#[ignore]
fn drain_reads_the_held_cursor_to_its_end_whole() {
    let s = session();
    let limited = RunOptions {
        limit: 1000,
        max_rows: 10_000,
    };
    let sql = "SELECT g, CASE WHEN g = 200000 THEN repeat('x', 70000) END                FROM generate_series(1, 250000) g";
    let ev = run(&*s, sql, limited);
    assert!(
        ev.contains(&RunEvent::ResultEnd {
            result_index: 0,
            row_count: 1000,
            more: true
        }),
        "{ev:?}"
    );
    let drained = Arc::new(Mutex::new(Vec::new()));
    let into = drained.clone();
    let ev = events(|sink| {
        s.drain(
            0,
            Box::new(move |row| {
                into.lock().unwrap().push(row);
                Ok(())
            }),
            sink,
        )
    });
    assert!(errors(&ev).is_empty(), "{ev:?}");
    assert!(matches!(
        ev.last(),
        Some(RunEvent::Done {
            cancelled: false,
            in_transaction: false,
            ..
        })
    ));
    let drained = drained.lock().unwrap();
    assert_eq!(drained.len(), 249_000);
    assert_eq!(drained[0], vec![FullCell::Number(1001.0), FullCell::Null]);
    assert_eq!(drained[248_999][0], FullCell::Number(250_000.0));
    assert_eq!(
        drained[200_000 - 1001][1],
        FullCell::Text("x".repeat(70_000))
    );
    assert!(!s.in_transaction());
    // The drain closed the cursor.
    let ev = events(|sink| s.fetch_more(0, 10, sink));
    assert_eq!(errors(&ev).len(), 1);

    // A cursor that read past the kept rows is refused, and closed.
    let ev = run(
        &*s,
        "SELECT g FROM generate_series(1, 5000) g",
        RunOptions {
            limit: 1000,
            max_rows: 500,
        },
    );
    assert!(errors(&ev).is_empty(), "{ev:?}");
    let ev = events(|sink| s.drain(0, Box::new(|_| panic!("nothing is read")), sink));
    assert!(ev.iter().any(
        |e| matches!(e, RunEvent::Error { message, .. } if message.contains("database.maxRows"))
    ));
    assert!(!s.in_transaction());
    let ev = events(|sink| s.fetch_more(0, 10, sink));
    assert_eq!(errors(&ev).len(), 1);

    // A row sink error stops the drain and closes the cursor.
    run(&*s, "SELECT g FROM generate_series(1, 5000) g", limited);
    let ev = events(|sink| s.drain(0, Box::new(|_| Err("disk full".into())), sink));
    assert!(ev
        .iter()
        .any(|e| matches!(e, RunEvent::Error { message, .. } if message == "disk full")));
    assert!(!s.in_transaction());
    let ev = run(&*s, "SELECT 3", limited);
    assert_eq!(rows(&ev, 0), vec![vec![Cell::Number(3.0)]]);
}
