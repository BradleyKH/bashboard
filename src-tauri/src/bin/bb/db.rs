//! `bb db`, the Database pane's agent commands (docs/design/database.md section 3.36,
//! "The `/db` route"). Each posts to `/db`. A connection string or password comes only from standard input,
//! never an argument, so it stays out of the process list and the shell's history; and no message
//! here repeats a value the user typed, so a secret in the wrong place is not echoed back.

use std::io::{self, IsTerminal};
use std::process::ExitCode;
use std::time::Duration;

use super::{DEFAULT_TIMEOUT, Pane, TIMEOUT, ci_answer, read_stdin};

const USAGE: &str = "usage: bb db add [options] | import [path] [--list] [--no-wait] | list | \
                     query <connection> \"<sql>\" [--format json|csv|md] [--limit n] | \
                     open <connection> [\"<sql>\"] [--run] [--tab|--collapsed] (see bb help)";
/// Longer than the core's 10-minute idle on a proposal plus its 1-minute sweep interval, so the
/// core's verdict arrives first.
const WAIT_TIMEOUT: Duration = Duration::from_secs(12 * 60);

const ARG_CONNECTION_STRING: &str = "a connection string is never accepted as an argument; \
                                     pipe it on standard input";
const ARG_PASSWORD: &str =
    "a password is never accepted as an argument; pipe it with --password-stdin";

#[derive(Debug, Default, PartialEq)]
struct Fields {
    host: Option<String>,
    port: Option<u16>,
    database: Option<String>,
    user: Option<String>,
    path: Option<String>,
}

impl Fields {
    fn any(&self) -> bool {
        *self != Fields::default()
    }
}

#[derive(Debug, PartialEq)]
struct AddArgs {
    name: Option<String>,
    tag: Option<String>,
    engine: Option<String>,
    save_password: bool,
    wait: bool,
    fields: Fields,
    password_stdin: bool,
}

impl AddArgs {
    /// What standard input holds: the connection string, or with field flags the password alone.
    fn stdin_is_password(&self) -> bool {
        self.fields.any()
    }

    fn needs_stdin(&self) -> bool {
        !self.fields.any() || self.password_stdin
    }
}

#[derive(Debug, PartialEq)]
struct ImportArgs {
    path: Option<String>,
    list: bool,
    wait: bool,
}

#[derive(Debug, PartialEq)]
struct QueryArgs {
    connection: String,
    sql: String,
    format: String,
    limit: Option<u64>,
}

#[derive(Debug, PartialEq)]
struct OpenArgs {
    connection: String,
    sql: Option<String>,
    run: bool,
    collapsed: bool,
    tab: bool,
}

#[derive(Debug, PartialEq)]
enum Command {
    Add(AddArgs),
    Import(ImportArgs),
    List,
    Query(QueryArgs),
    Open(OpenArgs),
}

/// The text before any `=`, so `--password=hunter2` is reported as `--password`.
fn flag_name(arg: &str) -> &str {
    arg.split('=').next().unwrap_or(arg)
}

/// The word after an option that takes a value, which is always the value even if it starts
/// with `-`.
fn value_of(
    flag: &str,
    it: &mut std::slice::Iter<'_, String>,
    slot: &mut Option<String>,
) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("{flag} given twice ({USAGE})"));
    }
    match it.next() {
        Some(v) if !v.is_empty() => {
            *slot = Some(v.clone());
            Ok(())
        }
        _ => Err(format!("{flag} needs a value ({USAGE})")),
    }
}

fn one_of(flag: &str, value: Option<String>, allowed: &[&str]) -> Result<Option<String>, String> {
    match value {
        Some(v) if !allowed.contains(&v.as_str()) => {
            Err(format!("{flag} takes {} ({USAGE})", allowed.join(", ")))
        }
        other => Ok(other),
    }
}

fn unknown_option(arg: &str) -> String {
    let name = flag_name(arg);
    let lower = name.to_ascii_lowercase();
    if lower.contains("pass") || lower == "--pwd" {
        return ARG_PASSWORD.into();
    }
    if ["conn", "url", "uri", "dsn"].iter().any(|k| lower.contains(k)) {
        return ARG_CONNECTION_STRING.into();
    }
    format!("unknown option \"{name}\" ({USAGE})")
}

fn parse_add(flags: &[String]) -> Result<AddArgs, String> {
    let (mut name, mut tag, mut engine) = (None, None, None);
    let (mut host, mut port, mut database, mut user, mut path) = (None, None, None, None, None);
    let (mut save_password, mut wait, mut password_stdin) = (false, true, false);
    let mut it = flags.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--name" => value_of("--name", &mut it, &mut name)?,
            "--tag" => value_of("--tag", &mut it, &mut tag)?,
            "--engine" => value_of("--engine", &mut it, &mut engine)?,
            "--host" => value_of("--host", &mut it, &mut host)?,
            "--port" => value_of("--port", &mut it, &mut port)?,
            "--database" => value_of("--database", &mut it, &mut database)?,
            "--user" => value_of("--user", &mut it, &mut user)?,
            "--path" => value_of("--path", &mut it, &mut path)?,
            "--save-password" => save_password = true,
            "--no-wait" => wait = false,
            "--password-stdin" => password_stdin = true,
            other if other.starts_with('-') => return Err(unknown_option(other)),
            // Nothing positional is valid, and the likeliest word here is a connection string.
            _ => return Err(ARG_CONNECTION_STRING.into()),
        }
    }
    let port = port
        .map(|p| {
            p.parse::<u16>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| format!("--port takes a number from 1 to 65535 ({USAGE})"))
        })
        .transpose()?;
    let fields = Fields { host, port, database, user, path };
    if password_stdin && !fields.any() {
        return Err(format!(
            "--password-stdin needs --host, --port, --database, --user, or --path; \
             without them standard input is the connection string ({USAGE})"
        ));
    }
    Ok(AddArgs {
        name,
        tag: one_of("--tag", tag, &["dev", "test", "prod"])?,
        engine: one_of("--engine", engine, &["postgres", "sqlserver", "mysql"])?,
        save_password,
        wait,
        fields,
        password_stdin,
    })
}

fn parse_import(flags: &[String]) -> Result<ImportArgs, String> {
    let (mut path, mut list, mut wait) = (None, false, true);
    for arg in flags {
        match arg.as_str() {
            "--list" => list = true,
            "--no-wait" => wait = false,
            other if other.starts_with('-') => return Err(unknown_option(other)),
            p if path.is_none() => path = Some(p.to_string()),
            _ => return Err(format!("import takes at most one path ({USAGE})")),
        }
    }
    Ok(ImportArgs { path, list, wait })
}

fn parse_query(flags: &[String]) -> Result<QueryArgs, String> {
    let (mut format, mut limit) = (None, None);
    let mut words = Vec::new();
    let mut it = flags.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--format" => value_of("--format", &mut it, &mut format)?,
            "--limit" => value_of("--limit", &mut it, &mut limit)?,
            // After `--` everything is a word, so SQL that starts with `-` still works.
            "--" => words.extend(it.by_ref().cloned()),
            other if other.starts_with('-') => return Err(unknown_option(other)),
            word => words.push(word.to_string()),
        }
    }
    let [connection, sql] = <[String; 2]>::try_from(words)
        .map_err(|_| format!("query takes a connection and one SQL string ({USAGE})"))?;
    let limit = limit
        .map(|l| {
            l.parse::<u64>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| format!("--limit takes a positive number ({USAGE})"))
        })
        .transpose()?;
    let format = one_of("--format", format, &["json", "csv", "md"])?.unwrap_or_else(|| "md".into());
    Ok(QueryArgs { connection, sql, format, limit })
}

fn parse_open(flags: &[String]) -> Result<OpenArgs, String> {
    let (mut run, mut collapsed, mut tab) = (false, false, false);
    let mut words = Vec::new();
    let mut it = flags.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--run" => run = true,
            "--collapsed" => collapsed = true,
            "--tab" | "-t" => tab = true,
            "--" => words.extend(it.by_ref().cloned()),
            other if other.starts_with('-') => return Err(unknown_option(other)),
            word => words.push(word.to_string()),
        }
    }
    if collapsed && tab {
        return Err(format!("--collapsed and --tab cannot be combined ({USAGE})"));
    }
    let mut words = words.into_iter();
    let (Some(connection), sql, None) = (words.next(), words.next(), words.next()) else {
        return Err(format!("open takes a connection and at most one SQL string ({USAGE})"));
    };
    if run && sql.is_none() {
        return Err(format!("--run needs SQL to run ({USAGE})"));
    }
    Ok(OpenArgs { connection, sql, run, collapsed, tab })
}

fn parse(rest: &[String]) -> Result<Command, String> {
    let Some((sub, flags)) = rest.split_first() else {
        return Err(USAGE.into());
    };
    match sub.as_str() {
        "add" => parse_add(flags).map(Command::Add),
        "import" => parse_import(flags).map(Command::Import),
        "list" if flags.is_empty() => Ok(Command::List),
        "list" => Err(format!("list takes no arguments ({USAGE})")),
        "query" => parse_query(flags).map(Command::Query),
        "open" => parse_open(flags).map(Command::Open),
        s if super::is_help(s) => Err(USAGE.into()),
        other => Err(format!("unknown db command \"{other}\" ({USAGE})")),
    }
}

/// `input` is standard input for `add`: the connection string, or the password when field flags
/// are given. It reaches the body only there.
fn body(command: &Command, cwd: &str, input: Option<&str>) -> serde_json::Value {
    use serde_json::json;
    match command {
        Command::Add(a) => {
            let mut body = json!({
                "op": "add",
                "cwd": cwd,
                "name": a.name,
                "tag": a.tag,
                "engine": a.engine,
                "savePassword": a.save_password,
                "wait": a.wait,
            });
            if a.stdin_is_password() {
                let f = &a.fields;
                body["fields"] = json!({
                    "host": f.host,
                    "port": f.port,
                    "database": f.database,
                    "user": f.user,
                    "path": f.path,
                });
                if a.password_stdin {
                    body["password"] = input.into();
                }
            } else {
                body["connectionString"] = input.into();
            }
            body
        }
        // A listing opens nothing, so there is nothing to wait for.
        Command::Import(i) => json!({
            "op": "import",
            "cwd": cwd,
            "path": i.path,
            "list": i.list,
            "wait": i.wait && !i.list,
        }),
        Command::List => json!({ "op": "list" }),
        Command::Query(q) => json!({
            "op": "query",
            "cwd": cwd,
            "connection": q.connection,
            "sql": q.sql,
            "format": q.format,
            "limit": q.limit,
        }),
        Command::Open(o) => json!({
            "op": "open",
            "cwd": cwd,
            "connection": o.connection,
            "sql": o.sql,
            "run": o.run,
            "collapsed": o.collapsed,
            "tab": o.tab,
        }),
    }
}

fn timeout(command: &Command) -> Duration {
    match command {
        Command::Add(a) if a.wait => WAIT_TIMEOUT,
        Command::Import(i) if i.wait && !i.list => WAIT_TIMEOUT,
        // A keyword search scans the repo's files, which a large repo can take a while over.
        Command::Query(_) | Command::Open(_) => DEFAULT_TIMEOUT,
        _ => TIMEOUT,
    }
}

/// What a command prints: `out` to standard output, `err` to standard error. `failed` is a query
/// the engine reported an error for, whose text is in `out`, so `bb` exits nonzero after printing.
#[derive(Debug, Default, PartialEq)]
struct Rendered {
    out: String,
    err: String,
    failed: bool,
}

fn text<'a>(v: &'a serde_json::Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

fn candidate_line(c: &serde_json::Value) -> String {
    let mut line = format!("{}  {}", text(c, "name"), text(c, "engine"));
    for key in ["host", "database"] {
        if let Some(v) = c[key].as_str().filter(|v| !v.is_empty()) {
            line.push_str(&format!("  {key}={v}"));
        }
    }
    line.push_str(&format!("  source={}  tag={}", text(c, "source"), text(c, "tag")));
    if c["passwordFound"].as_bool().unwrap_or(false) {
        line.push_str("  (password found)");
    }
    line
}

fn connections_table(list: &[serde_json::Value]) -> String {
    let rows: Vec<[&str; 4]> = list
        .iter()
        .map(|c| [text(c, "name"), text(c, "id"), text(c, "engine"), text(c, "tag")])
        .collect();
    let header = ["NAME", "ID", "ENGINE", "TAG"];
    let widths: [usize; 4] = std::array::from_fn(|i| {
        rows.iter().map(|r| r[i].chars().count()).chain([header[i].len()]).max().unwrap_or(0)
    });
    let line = |cells: &[&str; 4]| {
        let padded: Vec<String> =
            cells.iter().zip(widths).map(|(c, w)| format!("{c:<w$}")).collect();
        format!("{}\n", padded.join("  ").trim_end())
    };
    let mut table = line(&header);
    rows.iter().for_each(|r| table.push_str(&line(r)));
    table
}

/// Turns the core's 200 answer into output; `Err` is a failed outcome (the user cancelled).
fn render(answer: &serde_json::Value) -> Result<Rendered, String> {
    if answer["cancelled"].as_bool().unwrap_or(false) {
        return Err("cancelled".into());
    }
    if let Some(saved) = answer.get("saved").filter(|s| s.is_object()) {
        return Ok(Rendered {
            out: format!("Saved {} ({})\n", text(saved, "name"), text(saved, "id")),
            ..Rendered::default()
        });
    }
    if let Some(opened) = answer.get("opened").filter(|o| o.is_object()) {
        let tag = match text(opened, "tag") {
            "" | "none" => String::new(),
            t => format!(", tag {t}"),
        };
        return Ok(Rendered {
            out: format!(
                "Opened {} ({}{tag}) in a Database pane; its results show there, not here\n",
                text(opened, "name"),
                text(opened, "id"),
            ),
            ..Rendered::default()
        });
    }
    if answer["opened"].as_bool().unwrap_or(false) {
        return Ok(Rendered {
            out: "Opened the connection dialog in Bashboard; the connection is saved once the \
                  user confirms it\n"
                .into(),
            ..Rendered::default()
        });
    }
    if let Some(list) = answer["candidates"].as_array() {
        let out = if list.is_empty() {
            "No candidates found\n".to_string()
        } else {
            list.iter().map(|c| candidate_line(c) + "\n").collect()
        };
        return Ok(Rendered { out, ..Rendered::default() });
    }
    if let Some(list) = answer["connections"].as_array() {
        let out = if list.is_empty() {
            "No connections\n".to_string()
        } else {
            connections_table(list)
        };
        return Ok(Rendered { out, ..Rendered::default() });
    }
    if let Some(output) = answer["output"].as_str() {
        // A final newline keeps the prompt off the last row; nothing else is touched.
        let mut out = output.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        let err = if answer["truncated"].as_bool().unwrap_or(false) {
            "bb: the result stopped at the row limit; narrow the query or raise --limit\n".into()
        } else {
            String::new()
        };
        let failed = answer["failed"].as_bool().unwrap_or(false);
        return Ok(Rendered { out, err, failed });
    }
    Err("Bashboard sent an answer this bb does not understand".into())
}

/// Standard input holds the secret, so a terminal (where it would be typed in the clear, or
/// nothing is piped at all) is refused rather than prompted for.
fn read_input(for_password: bool) -> Result<String, String> {
    let what = if for_password { "the password" } else { "the connection string" };
    if io::stdin().is_terminal() {
        return Err(format!("{what} is read from standard input; pipe it in"));
    }
    let raw = read_stdin()?;
    // Only the line ending goes from a password, which may begin or end with a space.
    let input = if for_password {
        raw.trim_end_matches(['\r', '\n']).to_string()
    } else {
        raw.trim().to_string()
    };
    if input.is_empty() {
        return Err(format!("standard input is empty; pipe {what} in"));
    }
    Ok(input)
}

pub fn run(rest: &[String]) -> Result<ExitCode, String> {
    let command = parse(rest)?;
    let pane = Pane::from_env()?;
    let input = match &command {
        Command::Add(a) if a.needs_stdin() => Some(read_input(a.stdin_is_password())?),
        _ => None,
    };
    let request = serde_json::to_vec(&body(&command, &pane.cwd, input.as_deref()))
        .expect("a JSON value serializes");
    let raw = pane
        .post("/db", &request, timeout(&command))
        .map_err(|e| format!("could not reach Bashboard: {e}"))?;
    let answer = ci_answer(&raw).map_err(|e| e.message)?;
    let rendered = render(&answer)?;
    print!("{}", rendered.out);
    eprint!("{}", rendered.err);
    Ok(if rendered.failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    fn add(args: &[&str]) -> Result<AddArgs, String> {
        parse_add(&strings(args))
    }

    #[test]
    fn add_defaults_to_a_connection_string_on_stdin() {
        let a = add(&[]).unwrap();
        assert!(a.wait && !a.save_password && !a.fields.any() && a.needs_stdin());
        assert!(!a.stdin_is_password());
        let a = add(&[
            "--name", "orders", "--tag", "prod", "--engine", "sqlserver", "--save-password",
            "--no-wait",
        ])
        .unwrap();
        assert_eq!(a.name.as_deref(), Some("orders"));
        assert_eq!(a.tag.as_deref(), Some("prod"));
        assert_eq!(a.engine.as_deref(), Some("sqlserver"));
        assert!(a.save_password && !a.wait);
    }

    #[test]
    fn add_rejects_a_secret_given_as_an_argument() {
        for args in [
            &["postgres://u:hunter2@h/db"][..],
            &["--password", "hunter2"],
            &["--password=hunter2"],
            &["--pwd", "hunter2"],
        ] {
            let e = add(args).unwrap_err();
            assert!(e.contains("never accepted as an argument"), "{e}");
            assert!(!e.contains("hunter2"), "{e}");
        }
        let e = add(&["--connection-string=Server=x;Password=hunter2"]).unwrap_err();
        assert!(e.contains("pipe it on standard input") && !e.contains("hunter2"), "{e}");
        assert!(add(&["--password", "x"]).unwrap_err().contains("--password-stdin"));
        assert!(add(&["--url", "x"]).unwrap_err().contains("connection string"));
        let e = add(&["--bogus=hunter2"]).unwrap_err();
        assert!(e.contains("unknown option \"--bogus\"") && !e.contains("hunter2"), "{e}");
    }

    #[test]
    fn add_field_flags_and_password_stdin() {
        let a = add(&[
            "--host", "db.local", "--port", "5432", "--database", "app", "--user", "me",
            "--password-stdin",
        ])
        .unwrap();
        assert_eq!(a.fields.port, Some(5432));
        assert!(a.password_stdin && a.needs_stdin() && a.stdin_is_password());
        // Field flags alone read nothing from stdin.
        let a = add(&["--path", "app.db"]).unwrap();
        assert!(!a.needs_stdin());
        let e = add(&["--password-stdin"]).unwrap_err();
        assert!(e.contains("--password-stdin needs --host"), "{e}");
        let e = add(&["--name", "x", "--password-stdin"]).unwrap_err();
        assert!(e.contains("--password-stdin needs"), "{e}");
    }

    #[test]
    fn add_validates_values() {
        assert!(add(&["--tag", "staging"]).unwrap_err().contains("--tag takes dev, test, prod"));
        assert_eq!(add(&["--engine", "mysql"]).unwrap().engine.as_deref(), Some("mysql"));
        assert!(add(&["--engine", "oracle"]).unwrap_err().contains("--engine takes postgres, sqlserver, mysql"));
        assert!(add(&["--host", "h", "--port", "70000"]).unwrap_err().contains("--port"));
        assert!(add(&["--host", "h", "--port", "0"]).unwrap_err().contains("--port"));
        assert!(add(&["--name"]).unwrap_err().contains("--name needs a value"));
        assert!(add(&["--name", "a", "--name", "b"]).unwrap_err().contains("given twice"));
    }

    #[test]
    fn add_body_shapes() {
        let c = Command::Add(add(&["--name", "orders", "--tag", "dev"]).unwrap());
        assert_eq!(
            body(&c, "/r", Some("postgres://h/db")),
            json!({
                "op": "add", "cwd": "/r", "name": "orders", "tag": "dev", "engine": null,
                "savePassword": false, "wait": true, "connectionString": "postgres://h/db",
            })
        );
        let c = Command::Add(
            add(&[
                "--host", "h", "--port", "5432", "--user", "me", "--password-stdin",
                "--save-password", "--no-wait",
            ])
            .unwrap(),
        );
        let v = body(&c, "/r", Some("s3cret"));
        assert_eq!(
            v["fields"],
            json!({"host": "h", "port": 5432, "database": null, "user": "me", "path": null})
        );
        assert_eq!(v["password"], "s3cret");
        assert_eq!(v["savePassword"], true);
        assert_eq!(v["wait"], false);
        assert!(v.get("connectionString").is_none());
        // Without --password-stdin no password key exists, and never a connection string.
        let c = Command::Add(add(&["--path", "app.db"]).unwrap());
        let v = body(&c, "/r", None);
        assert!(v.get("password").is_none() && v.get("connectionString").is_none());
        assert_eq!(v["fields"]["path"], "app.db");
    }

    #[test]
    fn import_arguments_and_body() {
        let c = parse(&strings(&["import"])).unwrap();
        assert_eq!(c, Command::Import(ImportArgs { path: None, list: false, wait: true }));
        assert_eq!(
            body(&c, "/r", None),
            json!({"op": "import", "cwd": "/r", "path": null, "list": false, "wait": true})
        );
        let c = parse(&strings(&["import", "../app", "--list"])).unwrap();
        assert_eq!(
            body(&c, "/r", None),
            json!({"op": "import", "cwd": "/r", "path": "../app", "list": true, "wait": false})
        );
        assert!(parse(&strings(&["import", "a", "b"])).unwrap_err().contains("at most one path"));
        assert!(
            parse(&strings(&["import", "--password-stdin"]))
                .unwrap_err()
                .contains("never accepted")
        );
    }

    #[test]
    fn list_and_query() {
        assert_eq!(parse(&strings(&["list"])).unwrap(), Command::List);
        assert_eq!(body(&Command::List, "/r", None), json!({"op": "list"}));
        assert!(parse(&strings(&["list", "x"])).is_err());
        let c = parse(&strings(&["query", "orders", "select 1"])).unwrap();
        assert_eq!(
            body(&c, "/r", None),
            json!({
                "op": "query", "cwd": "/r", "connection": "orders", "sql": "select 1",
                "format": "md", "limit": null,
            })
        );
        let c = parse(&strings(&[
            "query", "--format", "csv", "orders", "select 1", "--limit", "5",
        ]))
        .unwrap();
        let v = body(&c, "/r", None);
        assert_eq!((v["format"].as_str(), v["limit"].as_u64()), (Some("csv"), Some(5)));
        let c = parse(&strings(&["query", "orders", "--", "-- note\nselect 1"])).unwrap();
        assert_eq!(body(&c, "/r", None)["sql"], "-- note\nselect 1");
        assert!(parse(&strings(&["query", "orders"])).unwrap_err().contains("one SQL string"));
        assert!(parse(&strings(&["query", "a", "b", "c"])).is_err());
        let e = parse(&strings(&["query", "a", "b", "--format", "xml"])).unwrap_err();
        assert!(e.contains("--format takes"), "{e}");
        assert!(parse(&strings(&["query", "a", "b", "--limit", "0"])).unwrap_err().contains("--limit"));
    }

    #[test]
    fn unknown_subcommands() {
        assert!(parse(&[]).unwrap_err().starts_with("usage: bb db"));
        assert!(parse(&strings(&["help"])).unwrap_err().starts_with("usage: bb db"));
        assert!(parse(&strings(&["drop"])).unwrap_err().contains("unknown db command \"drop\""));
    }

    #[test]
    fn timeouts() {
        let t = |a: &[&str]| timeout(&parse(&strings(a)).unwrap());
        assert_eq!(t(&["add"]), WAIT_TIMEOUT);
        assert_eq!(t(&["add", "--no-wait"]), TIMEOUT);
        assert_eq!(t(&["import"]), WAIT_TIMEOUT);
        assert_eq!(t(&["import", "--no-wait"]), TIMEOUT);
        assert_eq!(t(&["import", "--list"]), TIMEOUT);
        assert_eq!(t(&["list"]), TIMEOUT);
        assert_eq!(t(&["query", "a", "select 1"]), DEFAULT_TIMEOUT);
    }

    #[test]
    fn open_arguments() {
        let open = |args: &[&str]| parse(&strings(&[&["open"][..], args].concat()));
        let c = open(&["test", "select * from widgets", "--run", "--tab"]).unwrap();
        assert_eq!(
            body(&c, "/r", None),
            json!({
                "op": "open", "cwd": "/r", "connection": "test", "sql": "select * from widgets",
                "run": true, "collapsed": false, "tab": true,
            })
        );
        let c = open(&["orders", "--collapsed"]).unwrap();
        assert_eq!(
            c,
            Command::Open(OpenArgs {
                connection: "orders".into(),
                sql: None,
                run: false,
                collapsed: true,
                tab: false,
            })
        );
        // `--` lets SQL start with a dash.
        let c = open(&["orders", "--", "-- note\nselect 1"]).unwrap();
        assert!(matches!(c, Command::Open(OpenArgs { sql: Some(ref s), .. }) if s.starts_with("--")));
        assert!(open(&[]).unwrap_err().contains("a connection and at most one SQL"));
        assert!(open(&["a", "b", "c"]).is_err());
        assert!(open(&["a", "--run"]).unwrap_err().contains("--run needs SQL"));
        assert!(open(&["a", "--tab", "--collapsed"]).unwrap_err().contains("cannot be combined"));
        let e = open(&["a", "--password=hunter2"]).unwrap_err();
        assert!(!e.contains("hunter2"), "{e}");
    }

    #[test]
    fn renders_each_answer() {
        let r = render(&json!({"opened": {"id": "c1", "name": "Shop QA", "tag": "test"}})).unwrap();
        assert_eq!(
            r.out,
            "Opened Shop QA (c1, tag test) in a Database pane; its results show there, not here\n"
        );
        let r = render(&json!({"opened": {"id": "c2", "name": "Local", "tag": "none"}})).unwrap();
        assert!(r.out.starts_with("Opened Local (c2) in"), "{}", r.out);
        let r = render(&json!({"saved": {"id": "c1", "name": "orders"}})).unwrap();
        assert_eq!(r.out, "Saved orders (c1)\n");
        assert!(render(&json!({"opened": true})).unwrap().out.contains("dialog"));
        assert_eq!(render(&json!({"cancelled": true})), Err("cancelled".into()));
        assert!(render(&json!({"nope": 1})).is_err());

        let r = render(&json!({"candidates": [
            {"name": "app", "engine": "postgres", "host": "localhost", "database": "app",
             "source": "appsettings.json", "tag": "dev", "passwordFound": true},
            {"name": "x", "engine": "sqlite", "source": ".env", "tag": "dev",
             "passwordFound": false},
        ]}))
        .unwrap();
        assert_eq!(
            r.out,
            "app  postgres  host=localhost  database=app  source=appsettings.json  tag=dev  \
             (password found)\nx  sqlite  source=.env  tag=dev\n"
        );
        assert_eq!(render(&json!({"candidates": []})).unwrap().out, "No candidates found\n");

        let r = render(&json!({"connections": [
            {"id": "c1", "name": "orders", "engine": "postgres", "tag": "dev"},
            {"id": "c2", "name": "a", "engine": "sqlserver", "tag": "prod"},
        ]}))
        .unwrap();
        assert_eq!(
            r.out,
            "NAME    ID  ENGINE     TAG\norders  c1  postgres   dev\na       c2  sqlserver  prod\n"
        );

        let r = render(&json!({"output": "| a |\n", "truncated": false})).unwrap();
        assert_eq!((r.out.as_str(), r.err.as_str(), r.failed), ("| a |\n", "", false));
        let r = render(&json!({
            "output": "Error: attempt to write a readonly database", "truncated": false,
            "failed": true,
        }))
        .unwrap();
        assert_eq!(r.out, "Error: attempt to write a readonly database\n");
        assert!(r.failed);
        let r = render(&json!({"output": "a,b", "truncated": true})).unwrap();
        assert_eq!(r.out, "a,b\n");
        assert!(r.err.contains("row limit"));
    }
}
