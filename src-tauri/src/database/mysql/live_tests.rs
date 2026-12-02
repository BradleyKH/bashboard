//! Tests against a real MySQL and a real MariaDB server (docs/design/database.md section 3.36),
//! ignored by default so `cargo test` needs no server. Run them with
//! `cargo test database::mysql -- --ignored`, with `BASHBOARD_TEST_MYSQL` and
//! `BASHBOARD_TEST_MARIADB` set to `host:port:user:database:password` (the password is everything
//! after the fourth colon, so it may hold colons), for example throwaway containers:
//! `docker run -e MYSQL_ROOT_PASSWORD=bbtest -e MYSQL_DATABASE=bbtest -p 127.0.0.1:13306:3306 mysql:8.4`
//! gives `127.0.0.1:13306:root:bbtest:bbtest`, and the same with `mariadb:11` on another port.
//! The user needs rights to create tables and procedures in the database. A test whose variable
//! is unset prints a note and passes, so one server is enough. Every scenario runs against each
//! server through `on_both!`; the tests create tables and procedures named `bb_live_<pid>_<tag>`
//! in that database and drop them when done, whether or not the test passed.

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde_json::json;

use super::super::{
    Cell, ConnectionRecord, Credential, CutValue, EventSink, FullCell, RunEvent, RunOptions, SchemaKind, Secret,
    SchemaNode, Session,
};

const OPTIONS: RunOptions = RunOptions { limit: 1000, max_rows: 100_000 };
const MYSQL_VAR: &str = "BASHBOARD_TEST_MYSQL";
const MARIADB_VAR: &str = "BASHBOARD_TEST_MARIADB";

/// Which server a scenario is running against.
#[derive(Clone, Copy, PartialEq)]
enum Flavor {
    MySql,
    MariaDb,
}

#[derive(Clone)]
struct Server {
    host: String,
    port: u16,
    user: String,
    database: String,
    password: String,
    flavor: Flavor,
}

/// The server named by `var`, or None (after a note) when it is unset.
fn server(var: &str, flavor: Flavor) -> Option<Server> {
    let Ok(value) = std::env::var(var) else {
        eprintln!("skipped: {var} is not set (host:port:user:database:password)");
        return None;
    };
    let mut parts = value.splitn(5, ':');
    let mut next = || parts.next().unwrap_or_else(|| panic!("{var} is host:port:user:database:password")).to_string();
    let (host, port, user, database, password) = (next(), next(), next(), next(), next());
    Some(Server { host, port: port.parse().expect("a port number"), user, database, password, flavor })
}

impl Server {
    fn record(&self, read_only: bool) -> ConnectionRecord {
        // Prefer TLS whatever the host, since a container's certificate is self-signed and a
        // non-loopback host would otherwise default to verifying it.
        serde_json::from_value(json!({
            "id": "live", "name": "Live", "engine": "mysql", "host": self.host, "port": self.port,
            "user": self.user, "database": self.database, "tls": { "mode": "prefer" }, "readOnly": read_only
        }))
        .unwrap()
    }

    fn open(&self, read_only: bool) -> Result<Box<dyn Session>, String> {
        super::open(&self.record(read_only), Some(Credential::Password(Secret::new(self.password.clone()))), None)
    }

    fn connect(&self) -> Box<dyn Session> {
        self.open(false).expect("connect")
    }

    /// A name no other test, process, or earlier failed run shares.
    fn unique(&self, tag: &str) -> String {
        format!("bb_live_{}_{tag}", std::process::id())
    }
}

/// Drops what a test created, even when it panicked. It never panics itself, since it can run
/// while another panic unwinds.
struct Cleanup {
    server: Server,
    statements: Vec<String>,
}

impl Cleanup {
    fn new(server: &Server, statements: &[String]) -> Self {
        let cleanup = Cleanup { server: server.clone(), statements: statements.to_vec() };
        cleanup.run();
        cleanup
    }

    fn run(&self) {
        let Ok(session) = self.server.open(false) else { return };
        for statement in &self.statements {
            let (sink, rx) = sink();
            if session.run(statement.clone(), OPTIONS, sink).is_ok() {
                while let Ok(event) = rx.recv_timeout(Duration::from_secs(30)) {
                    if matches!(event, RunEvent::Done { .. }) {
                        break;
                    }
                }
            }
        }
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        self.run();
    }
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

/// A run that must finish without an error event.
fn run_ok(session: &dyn Session, sql: &str) -> Vec<RunEvent> {
    let events = run(session, sql);
    assert!(errors(&events).is_empty(), "{sql}: {events:?}");
    events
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

fn columns_of(events: &[RunEvent], index: usize) -> Vec<crate::database::Column> {
    events
        .iter()
        .find_map(|e| match e {
            RunEvent::ResultStart { result_index, columns } if *result_index == index => Some(columns.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no result {index}: {events:?}"))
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

fn num(n: f64) -> Cell {
    Cell::Number(n)
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

fn names(nodes: &[SchemaNode]) -> Vec<String> {
    nodes.iter().map(|n| n.name.clone()).collect()
}

/// Fills a new table `table` with 1 through 25, for the row-limit scenarios. The scenario makes
/// its `Cleanup` before it opens its session, so the drop runs after the session (and any result
/// it still holds open) is gone; a held result keeps a metadata lock that would stall the drop.
fn fill_series(session: &dyn Session, table: &str) {
    let values = (1..=25).map(|n| format!("({n})")).collect::<Vec<_>>().join(", ");
    run_ok(session, &format!("CREATE TABLE `{table}` (n INT NOT NULL PRIMARY KEY); INSERT INTO `{table}` VALUES {values}"));
}

fn series_cleanup(server: &Server, tag: &str) -> (String, Cleanup) {
    let table = server.unique(tag);
    let cleanup = Cleanup::new(server, &[format!("DROP TABLE IF EXISTS `{table}`")]);
    (table, cleanup)
}

fn connects_and_names_its_flavor(server: &Server) {
    let session = server.connect();
    let info = session.info();
    let expected = if server.flavor == Flavor::MariaDb { "MariaDB " } else { "MySQL " };
    assert!(info.server_version.starts_with(expected), "{}", info.server_version);
    assert!(info.server_version.len() > expected.len(), "{}", info.server_version);
    assert_eq!(info.database, server.database);
    assert!(info.databases && !info.read_only_enforced && !info.in_transaction);
    assert_eq!(rows_of(&run_ok(&*session, "SELECT 1"), 0), vec![vec![num(1.0)]]);
}

fn converts_each_type(server: &Server) {
    let t = server.unique("values");
    let _cleanup = Cleanup::new(server, &[format!("DROP TABLE IF EXISTS `{t}`")]);
    let session = server.connect();
    run_ok(
        &*session,
        &format!(
            "CREATE TABLE `{t}` (id INT NOT NULL PRIMARY KEY, c_tiny TINYINT, c_tinyu TINYINT UNSIGNED, c_bool BOOL, \
             c_tiny1 TINYINT(1), c_small SMALLINT, c_medium MEDIUMINT, c_int INT, c_safe BIGINT, c_big BIGINT, \
             c_bigu BIGINT UNSIGNED, c_dec DECIMAL(20,6), c_float FLOAT, c_double DOUBLE, c_date DATE, \
             c_datetime DATETIME(3), c_ts TIMESTAMP NULL, c_time TIME(3), c_year YEAR, c_json JSON, c_bit BIT(8), \
             c_binary BINARY(4), c_varbinary VARBINARY(10), c_blob BLOB, c_text TEXT, c_long MEDIUMTEXT, \
             c_char CHAR(3), c_enum ENUM('small','large'), c_set SET('x','y','z'), c_point POINT, c_null INT);\n\
             INSERT INTO `{t}` VALUES (1, -128, 255, 1, 0, 32767, -8388608, 2147483647, 9007199254740992, \
             9007199254740993, 18446744073709551615, 12345678901234.123456, 1.5, 0.1, '2024-02-29', \
             '2024-02-29 12:34:56.123', '2024-01-02 03:04:05', '-12:34:56.789', 2024, '{{\"a\": 1}}', b'10101010', \
             'ab', 0xDEAD, UNHEX(REPEAT('AB', 300)), 'h\u{e9}llo', REPEAT('x', 70000), 'ab', 'large', 'x,z', \
             ST_GeomFromText('POINT(1 2)'), NULL)"
        ),
    );
    let events = run_ok(&*session, &format!("SELECT * FROM `{t}` WHERE id = 1"));
    let columns = columns_of(&events, 0);
    let rows = rows_of(&events, 0);
    assert_eq!(rows.len(), 1);
    let column = |name: &str| columns.iter().position(|c| c.name == name).unwrap_or_else(|| panic!("no column {name}"));
    let cell = |name: &str| rows[0][column(name)].clone();
    let type_of = |name: &str| columns[column(name)].type_name.clone();

    // MySQL has no boolean type, so BOOL and TINYINT(1) are numbers.
    assert_eq!(cell("c_tiny"), num(-128.0));
    assert_eq!(cell("c_tinyu"), num(255.0));
    assert_eq!(cell("c_bool"), num(1.0));
    assert_eq!(cell("c_tiny1"), num(0.0));
    assert_eq!(cell("c_small"), num(32767.0));
    assert_eq!(cell("c_medium"), num(-8388608.0));
    assert_eq!(cell("c_int"), num(2147483647.0));
    // An integer is a number only up to 2^53.
    assert_eq!(cell("c_safe"), num(9007199254740992.0));
    assert_eq!(cell("c_big"), text("9007199254740993"));
    assert_eq!(cell("c_bigu"), text("18446744073709551615"));
    assert_eq!(cell("c_dec"), text("12345678901234.123456"));
    assert_eq!(cell("c_float"), num(1.5));
    assert_eq!(cell("c_double"), num(0.1));
    assert_eq!(cell("c_date"), text("2024-02-29"));
    assert_eq!(cell("c_datetime"), text("2024-02-29T12:34:56.123"));
    assert_eq!(cell("c_ts"), text("2024-01-02T03:04:05"));
    assert_eq!(cell("c_time"), text("-12:34:56.789"));
    assert_eq!(cell("c_year"), text("2024"));
    assert_eq!(cell("c_json"), text("{\"a\": 1}"));
    assert_eq!(cell("c_bit"), Cell::Cut(CutValue { cut: "aa".into(), full_length: 1, binary: true }));
    assert_eq!(cell("c_binary"), Cell::Cut(CutValue { cut: "61620000".into(), full_length: 4, binary: true }));
    assert_eq!(cell("c_varbinary"), Cell::Cut(CutValue { cut: "dead".into(), full_length: 2, binary: true }));
    // A blob is always cut, to the hex of its first 256 bytes.
    assert_eq!(cell("c_blob"), Cell::Cut(CutValue { cut: "ab".repeat(256), full_length: 300, binary: true }));
    // TEXT shares the blob wire type and is told from it by its character set.
    assert_eq!(cell("c_text"), text("h\u{e9}llo"));
    assert!(matches!(cell("c_long"), Cell::Cut(CutValue { cut, full_length: 70000, binary: false }) if cut.len() == 64 * 1024));
    assert_eq!(cell("c_char"), text("ab"));
    assert_eq!(cell("c_enum"), text("large"));
    assert_eq!(cell("c_set"), text("x,z"));
    assert!(matches!(cell("c_point"), Cell::Cut(CutValue { binary: true, .. })), "{:?}", cell("c_point"));
    assert_eq!(cell("c_null"), Cell::Null);

    assert_eq!(type_of("c_tinyu"), "tinyint unsigned");
    assert_eq!(type_of("c_big"), "bigint");
    assert_eq!(type_of("c_bigu"), "bigint unsigned");
    assert_eq!(type_of("c_dec"), "decimal");
    assert_eq!(type_of("c_date"), "date");
    assert_eq!(type_of("c_datetime"), "datetime");
    assert_eq!(type_of("c_time"), "time");
    assert_eq!(type_of("c_year"), "year");
    assert_eq!(type_of("c_text"), "text");
    assert_eq!(type_of("c_blob"), "blob");
    assert!(columns[column("c_null")].nullable == Some(true) && columns[column("id")].nullable == Some(false));
    // MariaDB's JSON is a LONGTEXT with a check, so only MySQL reports the type.
    assert_eq!(columns[column("c_json")].json, server.flavor == Flavor::MySql);

    // The session keeps what was cut, whole.
    let blob = session.cell_value(0, 0, column("c_blob")).unwrap();
    assert!(blob.binary && blob.text.as_deref() == Some("ab".repeat(300).as_str()));
    let long = session.cell_value(0, 0, column("c_long")).unwrap();
    assert!(!long.binary && long.text.map(|t| t.len()) == Some(70000));
    assert_eq!(session.cell_value(0, 0, column("c_null")).unwrap().text, None);
    let snapshot = session.result_snapshot(0).unwrap();
    assert_eq!(snapshot.rows[0][column("c_blob")], FullCell::Binary(vec![0xab; 300]));
    assert_eq!(snapshot.rows[0][column("c_long")], FullCell::Text("x".repeat(70000)));

    // A zero date is not a calendar date, so it stays the text the server sends. A strict
    // `sql_mode` refuses to store one.
    run_ok(
        &*session,
        &format!("SET SESSION sql_mode = ''; INSERT INTO `{t}` (id, c_date, c_datetime) VALUES (2, '0000-00-00', '0000-00-00 00:00:00')"),
    );
    let events = run_ok(&*session, &format!("SELECT c_date, c_datetime FROM `{t}` WHERE id = 2"));
    let row = &rows_of(&events, 0)[0];
    assert_eq!(row[0], text("0000-00-00"));
    assert!(matches!(&row[1], Cell::Text(t) if t.starts_with("0000-00-00") && !t.contains('T')), "{row:?}");
}

fn runs_a_two_result_script(server: &Server) {
    let session = server.connect();
    let events = run_ok(&*session, "SELECT 1 AS a, 'x' AS b;\nSELECT 2 AS c, NULL AS d");
    let first: Vec<_> = columns_of(&events, 0).into_iter().map(|c| c.name).collect();
    let second: Vec<_> = columns_of(&events, 1).into_iter().map(|c| c.name).collect();
    assert_eq!((first, second), (vec!["a".to_string(), "b".into()], vec!["c".to_string(), "d".into()]));
    assert_eq!(rows_of(&events, 0), vec![vec![num(1.0), text("x")]]);
    assert_eq!(rows_of(&events, 1), vec![vec![num(2.0), Cell::Null]]);
    assert_eq!(ends(&events), vec![(0, 1, false), (1, 1, false)]);
    assert_eq!(done(&events), (false, false));
}

fn stops_at_the_limit_and_fetches_more_to_the_end(server: &Server) {
    let (table, _cleanup) = series_cleanup(server, "limit");
    let session = server.connect();
    fill_series(&*session, &table);
    let options = RunOptions { limit: 10, max_rows: 100 };
    let events = run_with(&*session, &format!("SELECT n FROM `{table}` ORDER BY n"), options);
    assert!(errors(&events).is_empty(), "{events:?}");
    assert_eq!(ends(&events), vec![(0, 10, true)]);
    assert_eq!(rows_of(&events, 0).len(), 10);
    let more = fetch(&*session, 0, 10);
    assert_eq!(ends(&more), vec![(0, 20, true)]);
    assert_eq!(rows_of(&more, 0)[0], vec![num(11.0)]);
    let last = fetch(&*session, 0, 10);
    assert_eq!(ends(&last), vec![(0, 25, false)]);
    assert_eq!(rows_of(&last, 0).len(), 5);
    let gone = fetch(&*session, 0, 10);
    assert!(errors(&gone)[0].0.contains("no longer open"), "{gone:?}");
    // Every kept row is there for export.
    assert_eq!(session.result_snapshot(0).unwrap().rows.len(), 25);
    // The session is usable after the held result ends.
    assert_eq!(rows_of(&run_ok(&*session, "SELECT 7"), 0), vec![vec![num(7.0)]]);
}

fn a_limited_result_before_another_statement_is_read_through(server: &Server) {
    let (table, _cleanup) = series_cleanup(server, "before");
    let session = server.connect();
    fill_series(&*session, &table);
    let sql = format!("SELECT n FROM `{table}` ORDER BY n;\nSELECT 'after'");
    let events = run_with(&*session, &sql, RunOptions { limit: 10, max_rows: 100 });
    assert!(errors(&events).is_empty(), "{events:?}");
    assert_eq!(ends(&events), vec![(0, 10, false), (1, 1, false)]);
    assert!(messages(&events)[0].contains("only a script's last result can fetch more"), "{events:?}");
    assert_eq!(rows_of(&events, 1), vec![vec![text("after")]]);
    // A held result is read through by the next run, which still works.
    run_with(&*session, &format!("SELECT n FROM `{table}`"), RunOptions { limit: 5, max_rows: 100 });
    assert_eq!(rows_of(&run_ok(&*session, "SELECT 1"), 0), vec![vec![num(1.0)]]);
}

fn creates_a_procedure_with_delimiter_and_calls_it(server: &Server) {
    let procedure = server.unique("proc");
    let _cleanup = Cleanup::new(server, &[format!("DROP PROCEDURE IF EXISTS `{procedure}`")]);
    let session = server.connect();
    let script = format!(
        "DELIMITER $$\nCREATE PROCEDURE `{procedure}`()\nBEGIN\n  SELECT 1 AS one;\n  SELECT 2 AS two;\nEND$$\nDELIMITER ;\nCALL `{procedure}`();"
    );
    let events = run_ok(&*session, &script);
    // The two result sets of the call; its closing OK packet says nothing more.
    assert_eq!(rows_of(&events, 0), vec![vec![num(1.0)]]);
    assert_eq!(rows_of(&events, 1), vec![vec![num(2.0)]]);
    assert_eq!(ends(&events), vec![(0, 1, false), (1, 1, false)]);
    assert!(!messages(&events).iter().any(|m| m.contains("rows affected") && m != "0 rows affected"), "{events:?}");
    assert_eq!(rows_of(&run_ok(&*session, "SELECT 3"), 0), vec![vec![num(3.0)]]);
}

fn an_error_offset_points_at_its_line_in_the_second_statement(server: &Server) {
    let session = server.connect();
    let sql = "SELECT 1;\nSELECT 2,\n  FROM nowhere;\nSELECT 3";
    let events = run(&*session, sql);
    assert_eq!(rows_of(&events, 0), vec![vec![num(1.0)]]);
    let errs = errors(&events);
    assert_eq!(errs.len(), 1, "{events:?}");
    let (message, code, offset) = &errs[0];
    assert_eq!(code.as_deref(), Some("1064"), "{message}");
    // The syntax error is on the statement's line 2: the offset is on that line, at the start of
    // it or the quoted fragment the server names.
    let line_start = sql.find("  FROM").unwrap();
    let offset = offset.unwrap_or_else(|| panic!("no offset: {message}"));
    assert!((line_start..=sql.find("FROM").unwrap()).contains(&offset), "{offset} for {message}");
    // The script stops at the failed statement, and the session stays usable.
    assert_eq!(ends(&events), vec![(0, 1, false)]);
    assert_eq!(rows_of(&run_ok(&*session, "SELECT 1"), 0), vec![vec![num(1.0)]]);
}

fn cancel_kills_the_running_query(server: &Server) {
    let session = server.connect();
    let (waiting, rx) = sink();
    session.run("SELECT SLEEP(60)".into(), OPTIONS, waiting).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let started = Instant::now();
    session.interrupter().interrupt();
    let events = collect(rx);
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    assert_eq!(done(&events), (false, true), "{events:?}");
    // The connection survives a cancel that the server honored.
    assert_eq!(rows_of(&run_ok(&*session, "SELECT 1"), 0), vec![vec![num(1.0)]]);
    // A late cancel lands on nothing.
    session.interrupter().interrupt();
    assert_eq!(done(&run_ok(&*session, "SELECT 2")), (false, false));
}

fn reports_an_open_transaction(server: &Server) {
    let session = server.connect();
    assert_eq!(done(&run_ok(&*session, "START TRANSACTION")), (true, false));
    assert!(session.in_transaction() && session.info().in_transaction);
    assert_eq!(done(&run_ok(&*session, "SELECT 1")), (true, false));
    assert_eq!(done(&run_ok(&*session, "ROLLBACK")), (false, false));
    assert!(!session.in_transaction() && !session.info().in_transaction);
}

fn read_only_refuses_a_write(server: &Server) {
    let t = server.unique("readonly");
    let _cleanup = Cleanup::new(server, &[format!("DROP TABLE IF EXISTS `{t}`")]);
    run_ok(&*server.connect(), &format!("CREATE TABLE `{t}` (a INT)"));
    assert!(server.record(true).read_only);
    let session = server.open(true).expect("connect read only");
    // A query can turn the session setting off again, so the pane gets no lock.
    assert!(!session.info().read_only_enforced);
    let events = run(&*session, &format!("INSERT INTO `{t}` VALUES (1)"));
    let errs = errors(&events);
    assert_eq!(errs.len(), 1, "{events:?}");
    assert_eq!(errs[0].1.as_deref(), Some("1792"), "{}", errs[0].0);
    assert_eq!(rows_of(&run_ok(&*session, &format!("SELECT a FROM `{t}`")), 0), Vec::<Vec<Cell>>::new());
}

fn switches_database_with_use(server: &Server) {
    let session = server.connect();
    session.switch_database("information_schema").unwrap();
    assert_eq!(session.info().database, "information_schema");
    assert_eq!(rows_of(&run_ok(&*session, "SELECT DATABASE()"), 0), vec![vec![text("information_schema")]]);
    assert!(session.switch_database("no_such_database_here").is_err());
    assert_eq!(session.info().database, "information_schema");
    // A script's own `USE` is reflected too.
    run_ok(&*session, &format!("USE `{}`", server.database));
    assert_eq!(session.info().database, server.database);
    run_ok(&*session, "SELECT 1;\nuse information_schema;");
    assert_eq!(session.info().database, "information_schema");
    session.switch_database(&server.database).unwrap();
    assert_eq!(session.info().database, server.database);
}

fn drains_a_held_cursor_to_the_end(server: &Server) {
    let (table, _cleanup) = series_cleanup(server, "drain");
    let session = server.connect();
    fill_series(&*session, &table);
    // Only a script's last result holds its cursor.
    let events = run_with(&*session, &format!("SELECT 'before'; SELECT n FROM `{table}` ORDER BY n"), RunOptions { limit: 10, max_rows: 100 });
    assert_eq!(ends(&events), vec![(0, 1, false), (1, 10, true)]);
    let (rows, events) = drain(&*session, 1);
    assert!(errors(&events).is_empty(), "{events:?}");
    assert!(
        events.iter().all(|e| !matches!(e, RunEvent::Rows { .. } | RunEvent::ResultStart { .. } | RunEvent::ResultEnd { .. })),
        "{events:?}"
    );
    assert_eq!(done(&events), (false, false));
    assert_eq!(rows.len(), 15);
    assert_eq!(rows[0], vec![FullCell::Number(11.0)]);
    assert_eq!(rows.last().unwrap(), &vec![FullCell::Number(25.0)]);
    // Nothing was kept past the run's rows, and the cursor is closed.
    assert_eq!(session.result_snapshot(1).unwrap().rows.len(), 10);
    assert!(errors(&fetch(&*session, 1, 10))[0].0.contains("no longer open"));
    assert_eq!(rows_of(&run_ok(&*session, "SELECT 1"), 0), vec![vec![num(1.0)]]);

    // Rows streamed past max_rows are gone, so a drain is refused.
    run_with(&*session, &format!("SELECT n FROM `{table}` ORDER BY n"), RunOptions { limit: 5, max_rows: 5 });
    fetch(&*session, 0, 5);
    let (rows, events) = drain(&*session, 0);
    assert!(rows.is_empty());
    assert_eq!(errors(&events)[0].0, "Rows past database.maxRows were not kept; run the query again to save all rows.");
    assert!(errors(&drain(&*session, 0).1)[0].0.contains("no longer open"));

    // A sink error stops the drain; the connection and its transaction survive it.
    run_with(
        &*session,
        &format!("START TRANSACTION; SELECT n FROM `{table}` ORDER BY n"),
        RunOptions { limit: 5, max_rows: 100 },
    );
    let (sink, rx) = sink();
    session.drain(0, Box::new(|_| Err("The disk is full.".into())), sink).expect("drain");
    let events = collect(rx);
    assert_eq!(errors(&events)[0].0, "The disk is full.");
    assert_eq!(done(&events), (true, false));
    assert_eq!(rows_of(&run_ok(&*session, "SELECT 7"), 0), vec![vec![num(7.0)]]);
    assert!(session.in_transaction());
    run_ok(&*session, "ROLLBACK");
}

fn drain(session: &dyn Session, index: usize) -> (Vec<Vec<FullCell>>, Vec<RunEvent>) {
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

fn schema_tree_reaches_columns_and_indexes(server: &Server) {
    let (table, view, procedure) = (server.unique("tree_t"), server.unique("tree_v"), server.unique("tree_p"));
    let _cleanup = Cleanup::new(
        server,
        &[
            format!("DROP VIEW IF EXISTS `{view}`"),
            format!("DROP TABLE IF EXISTS `{table}`"),
            format!("DROP PROCEDURE IF EXISTS `{procedure}`"),
        ],
    );
    let session = server.connect();
    run_ok(
        &*session,
        &format!(
            "CREATE TABLE `{table}` (a INT NOT NULL, b INT NOT NULL, c VARCHAR(20) NULL, d DECIMAL(9,2) NULL, \
             PRIMARY KEY (a, b), KEY ix_c (c, d));\n\
             CREATE VIEW `{view}` AS SELECT a FROM `{table}`;\n\
             CREATE PROCEDURE `{procedure}`() SELECT 1"
        ),
    );
    let db = server.database.as_str();

    // The databases hide the system ones; the session's own is one of them.
    let root = session.schema(&[]).unwrap();
    assert!(root.iter().any(|n| n.name == db && n.kind == SchemaKind::Database && n.expandable && n.path == path(&[db])));
    for hidden in ["information_schema", "performance_schema", "mysql", "sys"] {
        assert!(!root.iter().any(|n| n.name.eq_ignore_ascii_case(hidden)), "{hidden} is listed");
    }
    let folders = session.schema(&path(&[db])).unwrap();
    assert_eq!(names(&folders), ["Tables", "Views", "Procedures", "Functions"]);
    assert!(folders.iter().all(|n| n.kind == SchemaKind::Folder && n.expandable));

    let tables = session.schema(&path(&[db, "Tables"])).unwrap();
    assert!(tables.iter().any(|n| n.name == table && n.kind == SchemaKind::Table && n.expandable), "{tables:?}");
    assert!(!names(&tables).contains(&view));
    let views = session.schema(&path(&[db, "Views"])).unwrap();
    assert!(views.iter().any(|n| n.name == view && n.kind == SchemaKind::View), "{views:?}");
    let procedures = session.schema(&path(&[db, "Procedures"])).unwrap();
    assert!(procedures.iter().any(|n| n.name == procedure && n.kind == SchemaKind::Procedure && !n.expandable), "{procedures:?}");
    assert!(!names(&session.schema(&path(&[db, "Functions"])).unwrap()).contains(&procedure));

    let columns = session.schema(&path(&[db, "Tables", &table])).unwrap();
    let summary: Vec<_> = columns.iter().map(|c| (c.name.as_str(), c.kind, c.primary_key, c.nullable)).collect();
    assert_eq!(
        summary,
        vec![
            ("a", SchemaKind::Column, true, Some(false)),
            ("b", SchemaKind::Column, true, Some(false)),
            ("c", SchemaKind::Column, false, Some(true)),
            ("d", SchemaKind::Column, false, Some(true)),
            ("Indexes", SchemaKind::Folder, false, None),
        ]
    );
    // MariaDB and older MySQL give an integer a display width.
    assert!(columns[0].detail.as_deref().is_some_and(|d| d.starts_with("int")), "{:?}", columns[0].detail);
    assert_eq!(columns[2].detail.as_deref(), Some("varchar(20)"));
    assert_eq!(columns[3].detail.as_deref(), Some("decimal(9,2)"));
    assert_eq!(columns[4].path, path(&[db, "Tables", &table, "Indexes"]));
    // A view has columns and no Indexes folder.
    assert_eq!(names(&session.schema(&path(&[db, "Views", &view])).unwrap()), ["a"]);

    let indexes = session.schema(&path(&[db, "Tables", &table, "Indexes"])).unwrap();
    let summary: Vec<_> = indexes.iter().map(|i| (i.name.as_str(), i.kind, i.detail.as_deref())).collect();
    assert_eq!(
        summary,
        vec![("ix_c", SchemaKind::Index, Some("c, d")), ("PRIMARY", SchemaKind::Index, Some("a, b"))]
    );

    // The session's own database does not limit what it can read.
    session.switch_database("information_schema").unwrap();
    assert!(names(&session.schema(&path(&[db, "Tables"])).unwrap()).contains(&table));
    // A path the tree lacks is an error; a database that is not there lists nothing.
    assert!(session.schema(&path(&[db, "Nope"])).is_err());
    assert!(session.schema(&path(&["no_such_database_here", "Tables"])).unwrap().is_empty());
}

/// One test per scenario per server, so a failure names both.
macro_rules! on_both {
    ($($scenario:ident),* $(,)?) => {
        mod on_mysql {
            $(
                #[test]
                #[ignore = "needs BASHBOARD_TEST_MYSQL"]
                fn $scenario() {
                    if let Some(server) = super::server(super::MYSQL_VAR, super::Flavor::MySql) {
                        super::$scenario(&server);
                    }
                }
            )*
        }
        mod on_mariadb {
            $(
                #[test]
                #[ignore = "needs BASHBOARD_TEST_MARIADB"]
                fn $scenario() {
                    if let Some(server) = super::server(super::MARIADB_VAR, super::Flavor::MariaDb) {
                        super::$scenario(&server);
                    }
                }
            )*
        }
    };
}

on_both!(
    connects_and_names_its_flavor,
    converts_each_type,
    runs_a_two_result_script,
    stops_at_the_limit_and_fetches_more_to_the_end,
    a_limited_result_before_another_statement_is_read_through,
    creates_a_procedure_with_delimiter_and_calls_it,
    an_error_offset_points_at_its_line_in_the_second_statement,
    cancel_kills_the_running_query,
    reports_an_open_transaction,
    read_only_refuses_a_write,
    switches_database_with_use,
    drains_a_held_cursor_to_the_end,
    schema_tree_reaches_columns_and_indexes,
);
