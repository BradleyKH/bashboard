//! `bb browse --shot` (docs/design/browser.md section 4.21): captures a Local Browser pane's page
//! to a PNG through `/pane` op `shot` and prints the file's path, for an agent to look at.

use std::process::ExitCode;
use std::time::Duration;

use serde_json::{json, Value};

use super::panes::post;
use super::Pane;

const USAGE: &str =
    "usage: bb browse [<url or .html file>] --shot [--pane <pane>] [--tab] (see bb help browse)";
/// Longer than the core's whole wait (the window opening the pane, the page loading, the capture
/// itself), so `bb` prints the core's answer rather than a dropped connection.
const SHOT_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Default, PartialEq)]
struct ShotArgs {
    url: Option<String>,
    pane: Option<String>,
    tab: bool,
}

/// Whether this `bb browse` is a capture; any other goes to `/cli` and only opens a pane.
pub fn wants_shot(rest: &[String]) -> bool {
    rest.iter().any(|a| a == "--shot")
}

fn parse(rest: &[String]) -> Result<ShotArgs, String> {
    let mut args = ShotArgs::default();
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        let pane = if arg == "--pane" {
            Some(
                it.next()
                    .ok_or_else(|| format!("--pane needs a pane ({USAGE})"))?
                    .as_str(),
            )
        } else {
            arg.strip_prefix("--pane=")
        };
        if let Some(p) = pane {
            if p.trim().is_empty() {
                return Err(format!("--pane needs a pane ({USAGE})"));
            }
            if args.pane.replace(p.to_string()).is_some() {
                return Err(format!("--pane given twice ({USAGE})"));
            }
        } else if arg == "--shot" {
        } else if arg == "--tab" || arg == "-t" {
            args.tab = true;
        } else if arg == "--collapsed" {
            return Err("--collapsed hides the pane, so it cannot be captured".into());
        } else if arg.starts_with('-') && arg.len() > 1 {
            return Err(format!("unknown option ({USAGE})"));
        } else if args.url.is_none() {
            args.url = Some(arg.clone());
        } else {
            return Err(USAGE.into());
        }
    }
    if args.url.is_some() && args.pane.is_some() {
        return Err(format!(
            "--pane names an open pane, so it does not combine with a URL ({USAGE})"
        ));
    }
    if args.tab && args.url.is_none() {
        return Err(format!(
            "--tab places a new pane, so it needs a URL ({USAGE})"
        ));
    }
    Ok(args)
}

fn body(args: &ShotArgs, cwd: &str) -> Value {
    let mut body = json!({ "op": "shot", "cwd": cwd });
    if let Some(url) = &args.url {
        body["url"] = json!(url);
    }
    if let Some(pane) = &args.pane {
        body["pane"] = json!(pane);
    }
    if args.tab {
        body["tab"] = json!(true);
    }
    body
}

/// `bb browse [<url>] --shot [--pane <pane>] [--tab]`.
pub fn shot(rest: &[String]) -> Result<ExitCode, String> {
    let args = parse(rest)?;
    let pane = Pane::from_env()?;
    let answer = post(&pane, &body(&args, &pane.cwd), SHOT_TIMEOUT)?;
    let path = answer
        .pointer("/shot/path")
        .and_then(Value::as_str)
        .ok_or("Bashboard did not say where it saved the screenshot")?;
    println!("{path}");
    if answer.pointer("/shot/loaded").and_then(Value::as_bool) == Some(false) {
        eprintln!("bb: the page was still loading when it was captured");
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn only_a_shot_flag_makes_a_capture() {
        assert!(wants_shot(&strings(&["5173", "--shot"])));
        assert!(wants_shot(&strings(&["--shot"])));
        assert!(!wants_shot(&strings(&["5173"])));
        assert!(!wants_shot(&strings(&["--tab", "5173"])));
    }

    #[test]
    fn parses_a_url_a_pane_or_neither() {
        assert_eq!(
            parse(&strings(&["--shot", "localhost:3000/docs", "--tab"])).unwrap(),
            ShotArgs {
                url: Some("localhost:3000/docs".into()),
                pane: None,
                tab: true
            }
        );
        assert_eq!(
            parse(&strings(&["--shot", "--pane", "docs site"])).unwrap(),
            ShotArgs {
                url: None,
                pane: Some("docs site".into()),
                tab: false
            }
        );
        assert_eq!(
            parse(&strings(&["--pane=v3", "--shot"]))
                .unwrap()
                .pane
                .as_deref(),
            Some("v3")
        );
        assert_eq!(parse(&strings(&["--shot"])).unwrap(), ShotArgs::default());
    }

    #[test]
    fn refuses_flags_that_conflict_or_hide_the_pane() {
        let refused = |args: &[&str]| parse(&strings(args)).unwrap_err();
        assert!(refused(&["5173", "--shot", "--pane", "v3"]).contains("does not combine"));
        assert!(refused(&["--shot", "--tab"]).contains("needs a URL"));
        assert!(refused(&["5173", "--shot", "--collapsed"]).contains("cannot be captured"));
        assert!(refused(&["5173", "--shot", "--wide"]).starts_with("unknown option"));
        assert!(refused(&["5173", "8080", "--shot"]).starts_with("usage: bb browse"));
        assert!(refused(&["--shot", "--pane"]).contains("needs a pane"));
        assert!(refused(&["--shot", "--pane", " "]).contains("needs a pane"));
        assert!(refused(&["--shot", "--pane", "a", "--pane", "b"]).contains("twice"));
    }

    #[test]
    fn the_body_carries_only_what_was_given() {
        let args = parse(&strings(&["5173", "--shot", "--tab"])).unwrap();
        assert_eq!(
            body(&args, "C:/repo"),
            json!({ "op": "shot", "cwd": "C:/repo", "url": "5173", "tab": true })
        );
        let args = parse(&strings(&["--shot", "--pane", "docs"])).unwrap();
        assert_eq!(
            body(&args, "C:/repo"),
            json!({ "op": "shot", "cwd": "C:/repo", "pane": "docs" })
        );
    }
}
