//! `bb panes`, `bb term read`, `bb term send`, `bb ship pr`, `bb containers logs`, and `bb scratch`
//! (docs/design/app.md section 3.13), each posting to `/pane`. The text to send may be anything an
//! agent types, so no message here repeats it, or the pane, container, or title argument.

use std::io::{self, IsTerminal};
use std::process::ExitCode;
use std::time::Duration;

use serde_json::{json, Value};

use super::{ci_answer, read_stdin, Pane, TIMEOUT};

const PANES_USAGE: &str = "usage: bb panes [--json] (see bb help panes)";
const READ_USAGE: &str = "usage: bb term read <pane> [--lines n] (see bb help term read)";
const SEND_USAGE: &str = "usage: bb term send <pane> <text>|- [--no-enter] (see bb help term send)";
const SHIP_PR_USAGE: &str = "usage: bb ship pr <number> (see bb help ship)";
const SCRATCH_USAGE: &str =
    "usage: bb scratch [text] [--to <pad>|--new] [--title <name>] [--tab|--collapsed] (see bb help scratch)";
const LOGS_USAGE: &str = "usage: bb containers logs <container> (see bb help containers)";
/// Longer than the core's own wait on the window for these ops, so `bb` prints the core's answer
/// (including "did not answer") rather than a dropped connection.
const SHIP_PR_TIMEOUT: Duration = Duration::from_secs(50);
const LOGS_TIMEOUT: Duration = Duration::from_secs(50);
const SCRATCH_TIMEOUT: Duration = Duration::from_secs(30);
/// Widest a `bb panes` cell gets before it is cut, so one long title keeps the table readable.
const MAX_CELL: usize = 32;

#[derive(Debug, PartialEq)]
struct ReadArgs {
    pane: String,
    lines: Option<u32>,
}

#[derive(Debug, PartialEq)]
enum SendText {
    Given(String),
    Stdin,
}

#[derive(Debug, PartialEq)]
struct SendArgs {
    pane: String,
    text: SendText,
    enter: bool,
}

/// `bb scratch`'s options. `text` is None when no words were given, so standard input supplies it.
#[derive(Debug, Default, PartialEq)]
struct ScratchArgs {
    text: Option<String>,
    to: Option<String>,
    new: bool,
    title: Option<String>,
    collapsed: bool,
    tab: bool,
}

fn parse_panes(rest: &[String]) -> Result<bool, String> {
    match rest {
        [] => Ok(false),
        [flag] if flag == "--json" => Ok(true),
        _ => Err(PANES_USAGE.into()),
    }
}

fn parse_read(rest: &[String]) -> Result<ReadArgs, String> {
    let mut pane = None;
    let mut lines = None;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        let value = if arg == "--lines" || arg == "-n" {
            Some(
                it.next()
                    .ok_or_else(|| format!("--lines needs a number ({READ_USAGE})"))?
                    .as_str(),
            )
        } else {
            arg.strip_prefix("--lines=")
        };
        if let Some(v) = value {
            if lines.is_some() {
                return Err(format!("--lines given twice ({READ_USAGE})"));
            }
            match v.parse::<u32>() {
                Ok(n) if n > 0 => lines = Some(n),
                _ => {
                    return Err(format!(
                        "--lines takes a whole number above 0 ({READ_USAGE})"
                    ))
                }
            }
        } else if arg.starts_with('-') && arg.len() > 1 {
            return Err(format!("unknown option ({READ_USAGE})"));
        } else if pane.is_none() {
            pane = Some(arg.clone());
        } else {
            return Err(format!(
                "give one pane; quote a name with spaces ({READ_USAGE})"
            ));
        }
    }
    let pane = pane.ok_or_else(|| format!("name a pane ({READ_USAGE})"))?;
    Ok(ReadArgs { pane, lines })
}

/// The pane comes first; the words after it, joined by spaces, are the text. `--` ends the
/// options, so text that starts with a dash goes after it. A lone `-` reads standard input.
fn parse_send(rest: &[String]) -> Result<SendArgs, String> {
    let mut pane = None;
    let mut words: Vec<&str> = Vec::new();
    let mut enter = true;
    let mut options = true;
    for arg in rest {
        if options && arg == "--" {
            options = false;
        } else if options && arg == "--no-enter" {
            enter = false;
        } else if options && arg.starts_with('-') && arg.len() > 1 {
            return Err(format!(
                "unknown option; put text that starts with - after -- ({SEND_USAGE})"
            ));
        } else if pane.is_none() {
            pane = Some(arg.clone());
        } else {
            words.push(arg);
        }
    }
    let pane = pane.ok_or_else(|| format!("name a pane ({SEND_USAGE})"))?;
    let text = match words.as_slice() {
        [] => {
            return Err(format!(
                "give the text to send, or - to read it from standard input ({SEND_USAGE})"
            ))
        }
        ["-"] => SendText::Stdin,
        _ => SendText::Given(words.join(" ")),
    };
    Ok(SendArgs { pane, text, enter })
}

/// The value of `--name <value>` or `--name=<value>`, if `arg` is that option.
fn option_value<'a>(
    arg: &'a str,
    name: &str,
    it: &mut std::slice::Iter<'a, String>,
) -> Option<Result<&'a str, String>> {
    if arg == name {
        return Some(
            it.next()
                .map(String::as_str)
                .ok_or_else(|| format!("{name} needs a value ({SCRATCH_USAGE})")),
        );
    }
    arg.strip_prefix(name)
        .and_then(|rest| rest.strip_prefix('='))
        .map(Ok)
}

/// The words that are not options, joined by spaces, are the text; with no words, the text is
/// read from standard input. `--` ends the options, so text that starts with `--` goes after it.
fn parse_scratch(rest: &[String]) -> Result<ScratchArgs, String> {
    let mut args = ScratchArgs::default();
    let mut words: Vec<&str> = Vec::new();
    let mut options = true;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        if !options {
            words.push(arg);
        } else if arg == "--" {
            options = false;
        } else if let Some(v) = option_value(arg, "--to", &mut it) {
            if args.to.replace(v?.to_string()).is_some() {
                return Err(format!("--to given twice ({SCRATCH_USAGE})"));
            }
        } else if let Some(v) = option_value(arg, "--title", &mut it) {
            if args.title.replace(v?.to_string()).is_some() {
                return Err(format!("--title given twice ({SCRATCH_USAGE})"));
            }
        } else if arg == "--new" {
            args.new = true;
        } else if arg == "--collapsed" {
            args.collapsed = true;
        } else if arg == "--tab" || arg == "-t" {
            args.tab = true;
        } else if arg.starts_with("--") {
            return Err(format!(
                "unknown option; put text that starts with -- after -- ({SCRATCH_USAGE})"
            ));
        } else {
            words.push(arg);
        }
    }
    if args.to.is_some() && args.new {
        return Err(format!("--to and --new cannot be combined ({SCRATCH_USAGE})"));
    }
    if args.to.is_some() && (args.tab || args.collapsed) {
        return Err(format!(
            "--tab and --collapsed place a new pad, so they do not combine with --to ({SCRATCH_USAGE})"
        ));
    }
    if args.tab && args.collapsed {
        return Err("--collapsed and --tab cannot be combined".into());
    }
    if args.title.as_deref().is_some_and(|t| t.trim().is_empty()) {
        return Err(format!("--title needs a name ({SCRATCH_USAGE})"));
    }
    if args.to.as_deref().is_some_and(|t| t.trim().is_empty()) {
        return Err(format!("--to needs a pad ({SCRATCH_USAGE})"));
    }
    args.text = (!words.is_empty()).then(|| words.join(" "));
    Ok(args)
}

/// Text piped in usually ends with the newline `echo` adds; Enter is sent separately.
fn strip_final_newline(mut text: String) -> String {
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    text
}

/// Posts one `/pane` op and reads its answer; `timeout` covers an op that waits on the window.
pub(super) fn post(pane: &Pane, body: &Value, timeout: Duration) -> Result<Value, String> {
    let request = serde_json::to_vec(body).expect("a JSON value serializes");
    let raw = pane
        .post("/pane", &request, timeout)
        .map_err(|e| format!("could not reach Bashboard: {e}"))?;
    ci_answer(&raw).map_err(|e| e.message)
}

/// `bb panes [--json]`.
pub fn panes(rest: &[String]) -> Result<ExitCode, String> {
    let json_out = parse_panes(rest)?;
    let pane = Pane::from_env()?;
    let answer = post(&pane, &json!({ "op": "list" }), TIMEOUT)?;
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&answer).expect("a JSON value serializes")
        );
    } else {
        print!("{}", render_table(&answer));
    }
    Ok(ExitCode::SUCCESS)
}

/// `bb term read` and `bb term send`; None for any other `bb term`, which goes to `/cli` and
/// opens a terminal. A folder named `read` or `send` is reached as `./read`.
pub fn term(rest: &[String]) -> Option<Result<ExitCode, String>> {
    let (sub, args) = rest.split_first()?;
    match sub.as_str() {
        "read" => Some(read(args)),
        "send" => Some(send(args)),
        _ => None,
    }
}

fn read(rest: &[String]) -> Result<ExitCode, String> {
    let args = parse_read(rest)?;
    let pane = Pane::from_env()?;
    let mut body = json!({ "op": "read", "pane": args.pane });
    if let Some(n) = args.lines {
        body["lines"] = json!(n);
    }
    let answer = post(&pane, &body, TIMEOUT)?;
    let text = answer
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !text.is_empty() {
        println!("{text}");
    }
    Ok(ExitCode::SUCCESS)
}

fn send(rest: &[String]) -> Result<ExitCode, String> {
    let args = parse_send(rest)?;
    let text = match args.text {
        SendText::Given(t) => t,
        SendText::Stdin => {
            if io::stdin().is_terminal() {
                return Err(format!(
                    "- reads the text from standard input; pipe it in ({SEND_USAGE})"
                ));
            }
            strip_final_newline(read_stdin()?)
        }
    };
    let pane = Pane::from_env()?;
    let answer = post(
        &pane,
        &json!({ "op": "send", "pane": args.pane, "text": text, "enter": args.enter }),
        TIMEOUT,
    )?;
    if let Some(id) = answer.pointer("/sent/id").and_then(Value::as_str) {
        println!("sent to {id}");
    }
    Ok(ExitCode::SUCCESS)
}

/// `bb scratch`: writes text into a scratch pad, opening one when no pad can take it.
pub fn scratch(rest: &[String]) -> Result<ExitCode, String> {
    let args = parse_scratch(rest)?;
    let pane = Pane::from_env()?;
    let text = match args.text {
        Some(t) => t,
        // A terminal has nothing piped in; `bb scratch` alone just opens (or shows) an empty pad.
        None if io::stdin().is_terminal() => String::new(),
        None => read_stdin()?,
    };
    let mut body = json!({ "op": "scratch", "text": text, "new": args.new });
    for (key, value) in [("to", &args.to), ("title", &args.title)] {
        if let Some(v) = value {
            body[key] = json!(v);
        }
    }
    if args.collapsed {
        body["collapsed"] = json!(true);
    }
    if args.tab {
        body["tab"] = json!(true);
    }
    let answer = post(&pane, &body, SCRATCH_TIMEOUT)?;
    println!("{}", pad_line(&answer));
    Ok(ExitCode::SUCCESS)
}

/// `Wrote to Draft email (v3)`; `Opened` or `Using` when no text went in.
fn pad_line(answer: &Value) -> String {
    let pad = answer.get("pad").cloned().unwrap_or_default();
    let text = |key: &str| pad.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let flag = |key: &str| pad.get(key).and_then(Value::as_bool).unwrap_or(false);
    let verb = if flag("wrote") {
        "Wrote to"
    } else if flag("created") {
        "Opened"
    } else {
        "Using"
    };
    format!("{verb} {} ({})", text("title"), text("id"))
}

/// `bb ship pr <n>`; None for any other `bb ship`, which goes to `/cli`.
pub fn ship(rest: &[String]) -> Option<Result<ExitCode, String>> {
    match rest.split_first() {
        Some((sub, args)) if sub == "pr" => Some(ship_pr(args)),
        _ => None,
    }
}

/// `bb containers logs <container>`; None for any other `bb containers`, which goes to `/cli`.
pub fn containers(rest: &[String]) -> Option<Result<ExitCode, String>> {
    match rest.split_first() {
        Some((sub, args)) if sub == "logs" => Some(container_logs(args)),
        _ => None,
    }
}

/// A pull request number, with or without a leading `#`.
fn parse_ship_pr(rest: &[String]) -> Result<u32, String> {
    let [arg] = rest else {
        return Err(SHIP_PR_USAGE.into());
    };
    match arg.strip_prefix('#').unwrap_or(arg).parse::<u32>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(format!("give a pull request number ({SHIP_PR_USAGE})")),
    }
}

/// The container's id, name, or keywords, as one argument or several words.
fn parse_logs(rest: &[String]) -> Result<String, String> {
    if rest.iter().any(|a| a.starts_with('-') && a.len() > 1) {
        return Err(format!("unknown option ({LOGS_USAGE})"));
    }
    let query = rest.join(" ");
    if query.trim().is_empty() {
        return Err(format!("name a container ({LOGS_USAGE})"));
    }
    Ok(query)
}

fn ship_pr(rest: &[String]) -> Result<ExitCode, String> {
    let number = parse_ship_pr(rest)?;
    let pane = Pane::from_env()?;
    let answer = post(
        &pane,
        &json!({ "op": "shipPr", "number": number, "cwd": pane.cwd }),
        SHIP_PR_TIMEOUT,
    )?;
    println!("{}", pull_line(&answer));
    Ok(ExitCode::SUCCESS)
}

/// `#12 Fix the parser`, with the state when it is not open.
fn pull_line(answer: &Value) -> String {
    let pull = answer.get("pull").cloned().unwrap_or_default();
    let number = pull.get("number").and_then(Value::as_u64).unwrap_or_default();
    let title = pull.get("title").and_then(Value::as_str).unwrap_or_default();
    match pull.get("state").and_then(Value::as_str) {
        Some(state) if state != "open" => format!("#{number} {title} ({state})"),
        _ => format!("#{number} {title}"),
    }
}

fn container_logs(rest: &[String]) -> Result<ExitCode, String> {
    let query = parse_logs(rest)?;
    let pane = Pane::from_env()?;
    let answer = post(
        &pane,
        &json!({ "op": "containerLogs", "container": query }),
        LOGS_TIMEOUT,
    )?;
    let name = answer
        .pointer("/container/name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    println!("Showing the logs of {name}");
    Ok(ExitCode::SUCCESS)
}

fn cut(text: &str) -> String {
    if text.chars().count() <= MAX_CELL {
        return text.to_string();
    }
    let kept: String = text.chars().take(MAX_CELL - 3).collect();
    format!("{kept}...")
}

fn last_folder(cwd: &str) -> &str {
    cwd.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
}

fn flags(p: &Value, caller: Option<&str>) -> String {
    let on = |key: &str| p.get(key).and_then(Value::as_bool).unwrap_or(false);
    let mut out = Vec::new();
    if caller.is_some_and(|c| p.get("id").and_then(Value::as_str) == Some(c)) {
        out.push("you");
    }
    for (key, label) in [
        ("focused", "focused"),
        ("collapsed", "collapsed"),
        ("agent", "agent"),
        ("openedByCli", "opened-by-bb"),
        ("agentsAllowed", "agents-allowed"),
        ("scratchEmpty", "empty"),
    ] {
        if on(key) {
            out.push(label);
        }
    }
    out.join(",")
}

/// One row per pane: id, kind, tab, name (or title), folder, command, ports, and flags.
fn render_table(answer: &Value) -> String {
    let caller = answer.get("caller").and_then(Value::as_str);
    let panes = answer
        .get("panes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if panes.is_empty() {
        return "No panes are open.\n".into();
    }
    let text = |p: &Value, key: &str| {
        p.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let mut rows = vec![[
        "ID", "KIND", "TAB", "NAME", "FOLDER", "COMMAND", "PORTS", "FLAGS",
    ]
    .map(String::from)
    .to_vec()];
    for p in &panes {
        let name = p
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty());
        let ports: Vec<String> = p
            .get("ports")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_u64)
                    .map(|n| n.to_string())
                    .collect()
            })
            .unwrap_or_default();
        rows.push(vec![
            text(p, "id"),
            text(p, "kind"),
            cut(&text(p, "tab")),
            cut(name
                .map_or_else(|| text(p, "title"), str::to_string)
                .as_str()),
            cut(last_folder(&text(p, "cwd"))),
            cut(&text(p, "command")),
            ports.join(","),
            flags(p, caller),
        ]);
    }
    let widths: Vec<usize> = (0..rows[0].len())
        .map(|c| rows.iter().map(|r| r[c].chars().count()).max().unwrap_or(0))
        .collect();
    let mut out = String::new();
    for r in rows {
        let line: Vec<String> = r
            .iter()
            .zip(&widths)
            .map(|(cell, w)| format!("{cell:<w$}"))
            .collect();
        out.push_str(line.join("  ").trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "hunter2-secret";

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn panes_takes_only_json() {
        assert_eq!(parse_panes(&[]), Ok(false));
        assert_eq!(parse_panes(&strings(&["--json"])), Ok(true));
        assert!(parse_panes(&strings(&["--all"])).is_err());
    }

    #[test]
    fn term_takes_read_and_send_and_leaves_the_rest_to_cli() {
        assert!(term(&[]).is_none());
        assert!(term(&strings(&["./read"])).is_none());
        assert!(term(&strings(&["src", "--", "pnpm", "dev"])).is_none());
        assert!(term(&strings(&["--tab"])).is_none());
    }

    #[test]
    fn read_arguments() {
        let r = |args: &[&str]| parse_read(&strings(args));
        assert_eq!(
            r(&["p2"]),
            Ok(ReadArgs {
                pane: "p2".into(),
                lines: None
            })
        );
        assert_eq!(
            r(&["api server", "--lines", "50"]),
            Ok(ReadArgs {
                pane: "api server".into(),
                lines: Some(50)
            })
        );
        assert_eq!(
            r(&["--lines=7", "p2"]),
            Ok(ReadArgs {
                pane: "p2".into(),
                lines: Some(7)
            })
        );
        assert_eq!(r(&["p2", "-n", "3"]).unwrap().lines, Some(3));
        for bad in [
            &[][..],
            &["p2", "--lines"],
            &["p2", "--lines", "0"],
            &["p2", "--lines", "x"],
            &["p2", "p3"],
            &["p2", "--all"],
        ] {
            assert!(r(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn send_arguments() {
        let s = |args: &[&str]| parse_send(&strings(args));
        assert_eq!(
            s(&["p2", "echo hi"]),
            Ok(SendArgs {
                pane: "p2".into(),
                text: SendText::Given("echo hi".into()),
                enter: true
            })
        );
        assert_eq!(
            s(&["p2", "echo", "hi"]).unwrap().text,
            SendText::Given("echo hi".into())
        );
        assert_eq!(s(&["--no-enter", "p2", "q"]).unwrap().enter, false);
        assert_eq!(s(&["p2", "q", "--no-enter"]).unwrap().enter, false);
        assert_eq!(s(&["p2", "-"]).unwrap().text, SendText::Stdin);
        assert_eq!(
            s(&["p2", "--", "-v", "--no-enter"]).unwrap(),
            SendArgs {
                pane: "p2".into(),
                text: SendText::Given("-v --no-enter".into()),
                enter: true,
            }
        );
        assert!(s(&["p2"]).is_err());
        assert!(s(&[]).is_err());
    }

    #[test]
    fn send_errors_never_repeat_the_text() {
        for args in [
            &["p2", SECRET, "--bogus"][..],
            &["p2", &format!("-{SECRET}")],
            &[&format!("--{SECRET}")],
        ] {
            let e = parse_send(&strings(args)).unwrap_err();
            assert!(!e.contains(SECRET), "{e}");
        }
        let e = parse_read(&strings(&["p2", SECRET])).unwrap_err();
        assert!(!e.contains(SECRET), "{e}");
    }

    #[test]
    fn piped_text_loses_one_final_newline() {
        assert_eq!(strip_final_newline("ls\n".into()), "ls");
        assert_eq!(strip_final_newline("ls\r\n".into()), "ls");
        assert_eq!(strip_final_newline("a\n\n".into()), "a\n");
        assert_eq!(strip_final_newline("ls".into()), "ls");
    }

    #[test]
    fn table_marks_the_caller_and_flags() {
        let answer = json!({
            "caller": "p1",
            "panes": [
                { "id": "p1", "kind": "terminal", "tab": "Main", "title": "bash", "cwd": "C:\\work\\api",
                  "ports": [], "focused": true, "agent": true },
                { "id": "p2", "kind": "terminal", "tab": "Main", "name": "pinger", "title": "ping",
                  "cwd": "/home/me/web/", "command": "PING", "ports": [3000, 5173], "openedByCli": true },
                { "id": "v1", "kind": "scratch", "tab": "Notes", "title": "Scratch", "scratchEmpty": true },
            ],
        });
        let table = render_table(&answer);
        let lines: Vec<&str> = table.lines().collect();
        assert!(lines[0].starts_with("ID  KIND"), "{table}");
        assert!(lines[1].starts_with("p1  terminal  Main   bash"), "{table}");
        assert!(lines[1].ends_with("you,focused,agent"), "{table}");
        assert!(lines[1].contains("api"), "{table}");
        assert!(
            lines[2].contains("pinger")
                && lines[2].contains("web")
                && lines[2].contains("3000,5173"),
            "{table}"
        );
        assert!(lines[2].ends_with("opened-by-bb"), "{table}");
        assert!(lines[3].ends_with("empty"), "{table}");
        assert_eq!(
            render_table(&json!({ "panes": [], "caller": null })),
            "No panes are open.\n"
        );
    }

    #[test]
    fn ship_and_containers_take_their_subcommand_and_leave_the_rest_to_cli() {
        assert!(ship(&[]).is_none());
        assert!(ship(&strings(&["--tab"])).is_none());
        assert!(containers(&[]).is_none());
        assert!(containers(&strings(&["-t"])).is_none());
    }

    #[test]
    fn ship_pr_takes_one_number() {
        let p = |args: &[&str]| parse_ship_pr(&strings(args));
        assert_eq!(p(&["12"]), Ok(12));
        assert_eq!(p(&["#7"]), Ok(7));
        for bad in [&[][..], &["0"], &["x"], &["1", "2"], &["-3"], &["--tab"]] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn logs_take_words_and_never_repeat_them() {
        let l = |args: &[&str]| parse_logs(&strings(args));
        assert_eq!(l(&["api"]), Ok("api".into()));
        assert_eq!(l(&["redis", "6379"]), Ok("redis 6379".into()));
        assert!(l(&[]).is_err());
        assert!(l(&[" "]).is_err());
        let e = l(&[SECRET, "--follow"]).unwrap_err();
        assert!(!e.contains(SECRET), "{e}");
    }

    #[test]
    fn pull_lines_show_a_state_other_than_open() {
        let line = |state: &str| {
            pull_line(&json!({ "pull": { "number": 12, "title": "Fix it", "state": state } }))
        };
        assert_eq!(line("open"), "#12 Fix it");
        assert_eq!(line("merged"), "#12 Fix it (merged)");
    }

    #[test]
    fn scratch_arguments() {
        let s = |args: &[&str]| parse_scratch(&strings(args));
        assert_eq!(s(&[]), Ok(ScratchArgs::default()));
        assert_eq!(s(&["-"]).unwrap().text, Some("-".into()));
        assert_eq!(s(&["hello", "world"]).unwrap().text, Some("hello world".into()));
        let a = s(&["--title", "Draft email", "--new", "body"]).unwrap();
        assert_eq!(
            a,
            ScratchArgs {
                text: Some("body".into()),
                title: Some("Draft email".into()),
                new: true,
                ..Default::default()
            }
        );
        let a = s(&["--to=draft", "P.S.", "--title=Final"]).unwrap();
        assert_eq!(
            (a.to.as_deref(), a.title.as_deref(), a.text.as_deref()),
            (Some("draft"), Some("Final"), Some("P.S."))
        );
        // Only the options before -- are options.
        let a = s(&["-t", "--", "--new", "--to", "x"]).unwrap();
        assert!(a.tab && !a.new && a.to.is_none());
        assert_eq!(a.text, Some("--new --to x".into()));
        // A value may start with a dash.
        assert_eq!(s(&["--title", "-x"]).unwrap().title, Some("-x".into()));
        assert!(s(&["--collapsed"]).unwrap().collapsed);
        // A title alone, with no text, is still no text.
        assert_eq!(s(&["--to", "draft", "--title", "Final"]).unwrap().text, None);
    }

    #[test]
    fn scratch_rejects_bad_combinations() {
        let s = |args: &[&str]| parse_scratch(&strings(args));
        for bad in [
            &["--to", "a", "--new"][..],
            &["--new", "--to=a"],
            &["--to", "a", "--tab"],
            &["--to", "a", "--collapsed"],
            &["--tab", "--collapsed"],
            &["--to"],
            &["--title"],
            &["--title", " "],
            &["--to", ""],
            &["--to", "a", "--to", "b"],
            &["--title", "a", "--title=b"],
            &["--bogus"],
        ] {
            assert!(s(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn scratch_errors_never_repeat_the_text_or_values() {
        for args in [
            &[SECRET, "--bogus"][..],
            &["--to", SECRET, "--new"],
            &["--to", SECRET, "--tab"],
            &["--title", SECRET, "--title", SECRET],
            &[&format!("--{SECRET}")],
            &["--to", SECRET, "--to", SECRET],
        ] {
            let e = parse_scratch(&strings(args)).unwrap_err();
            assert!(!e.contains(SECRET), "{e}");
        }
    }

    #[test]
    fn pad_lines_say_what_was_done() {
        let line = |wrote: bool, created: bool| {
            pad_line(&json!({ "pad": { "id": "v3", "title": "Draft email", "wrote": wrote, "created": created } }))
        };
        assert_eq!(line(true, true), "Wrote to Draft email (v3)");
        assert_eq!(line(true, false), "Wrote to Draft email (v3)");
        assert_eq!(line(false, true), "Opened Draft email (v3)");
        assert_eq!(line(false, false), "Using Draft email (v3)");
    }

    #[test]
    fn long_cells_are_cut() {
        assert_eq!(cut("short"), "short");
        let long = "x".repeat(40);
        assert_eq!(cut(&long).chars().count(), MAX_CELL);
        assert!(cut(&long).ends_with("..."));
    }
}
