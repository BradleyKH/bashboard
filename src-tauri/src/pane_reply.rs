//! Answers the page sends back for a `cli://command` the core asked it to run (docs/design/app.md
//! section 3.37). Most `bb` commands are fire and forget, but some report what the page did: the
//! pull request `bb ship pr` found, whether `bb containers logs` opened the logs. The core emits the
//! command with a `replyId`; the page runs it and calls `pane_reply` with `{ ok: true, ... }` or
//! `{ ok: false, message }`, where the message is the page's own text, never the agent's argument.
//! A route thread waits on the answer with a timeout, so a page that never answers (reloading,
//! hung, or not listening yet) costs the caller one plain error rather than a hang.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Map, Value};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::cli::CliCommand;
use crate::lock::LockExt;

/// Said when the page does not answer within the caller's timeout.
pub const NO_ANSWER: &str = "The Bashboard window did not answer.";
const UNREADABLE: &str = "The Bashboard window sent an unreadable answer.";

/// Pending replies by id. Each id is used once: settling or timing out removes it.
#[derive(Default)]
pub struct PaneReplies {
    next: AtomicU64,
    waiting: Mutex<HashMap<String, Sender<Value>>>,
}

impl PaneReplies {
    /// A new reply id and the receiver its answer arrives on. Register before emitting, so an
    /// answer that comes back at once still finds its waiter.
    pub fn register(&self) -> (String, Receiver<Value>) {
        let id = format!("r{}", self.next.fetch_add(1, Ordering::Relaxed) + 1);
        let (tx, rx) = mpsc::channel();
        self.waiting.lock_or_recover().insert(id.clone(), tx);
        (id, rx)
    }

    /// Hands `value` to the waiter for `id`. False for an id unknown, already settled, or timed out.
    pub fn settle(&self, id: &str, value: Value) -> bool {
        let Some(tx) = self.waiting.lock_or_recover().remove(id) else {
            return false;
        };
        tx.send(value).is_ok()
    }

    /// The answer for `id`, or `NO_ANSWER` after `timeout`, when the id is dropped so a late
    /// answer settles nothing.
    pub fn wait(&self, id: &str, rx: &Receiver<Value>, timeout: Duration) -> Result<Value, String> {
        match rx.recv_timeout(timeout) {
            Ok(value) => Ok(value),
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                self.waiting.lock_or_recover().remove(id);
                // The answer may have landed between the timeout and the removal.
                rx.try_recv().map_err(|_| NO_ANSWER.to_string())
            }
        }
    }
}

/// The page's answer to a `cli://command` that carried a `replyId`.
#[tauri::command]
pub fn pane_reply(state: State<'_, PaneReplies>, id: String, result: Value) {
    state.settle(&id, result);
}

/// `cli://command`'s payload with the reply id beside the command's own fields.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct WithReply<'a> {
    #[serde(flatten)]
    command: &'a CliCommand,
    reply_id: &'a str,
}

/// A page answer read as `Ok` with its fields other than `ok`, or `Err` with its message.
pub fn read_answer(value: Value) -> Result<Map<String, Value>, String> {
    let Value::Object(mut fields) = value else {
        return Err(UNREADABLE.into());
    };
    match fields.remove("ok") {
        Some(Value::Bool(true)) => Ok(fields),
        Some(Value::Bool(false)) => Err(fields
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.trim().is_empty())
            .unwrap_or(UNREADABLE)
            .to_string()),
        _ => Err(UNREADABLE.into()),
    }
}

/// Registers a reply, hands its id to `emit`, and waits up to `timeout` for the page's answer.
pub fn ask_with(
    replies: &PaneReplies,
    emit: impl FnOnce(&str) -> Result<(), String>,
    timeout: Duration,
) -> Result<Map<String, Value>, String> {
    let (id, rx) = replies.register();
    if emit(&id).is_err() {
        replies.waiting.lock_or_recover().remove(&id);
        return Err(NO_ANSWER.into());
    }
    read_answer(replies.wait(&id, &rx, timeout)?)
}

/// Emits `command` as `cli://command` with a reply id and waits up to `timeout` for the page to
/// run it: `Ok` with the answer's fields (without `ok`), or `Err` with the page's message or
/// `NO_ANSWER`. Blocks, so call it from a route thread, never the main one.
pub fn ask(
    app: &AppHandle,
    command: &CliCommand,
    timeout: Duration,
) -> Result<Map<String, Value>, String> {
    ask_with(
        &app.state::<PaneReplies>(),
        |reply_id| {
            app.emit("cli://command", WithReply { command, reply_id })
                .map_err(|e| e.to_string())
        },
        timeout,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::CliAction;
    use serde_json::json;
    use std::sync::Arc;
    use std::thread;

    const SHORT: Duration = Duration::from_millis(50);
    const LONG: Duration = Duration::from_secs(10);

    #[test]
    fn settle_wakes_the_waiter_once() {
        let replies = PaneReplies::default();
        let (id, rx) = replies.register();
        assert!(replies.settle(&id, json!({ "ok": true })));
        assert_eq!(replies.wait(&id, &rx, LONG), Ok(json!({ "ok": true })));
        assert!(
            !replies.settle(&id, json!({ "ok": true })),
            "an id settles once"
        );
    }

    #[test]
    fn ids_are_distinct() {
        let replies = PaneReplies::default();
        let (a, _ra) = replies.register();
        let (b, _rb) = replies.register();
        assert_ne!(a, b);
    }

    #[test]
    fn an_unknown_id_settles_nothing() {
        let replies = PaneReplies::default();
        assert!(!replies.settle("r99", json!({ "ok": true })));
    }

    #[test]
    fn a_reply_that_never_comes_times_out_and_is_forgotten() {
        let replies = PaneReplies::default();
        let (id, rx) = replies.register();
        assert_eq!(replies.wait(&id, &rx, SHORT), Err(NO_ANSWER.to_string()));
        assert!(
            !replies.settle(&id, json!({ "ok": true })),
            "a late answer finds no waiter"
        );
    }

    #[test]
    fn answers_from_another_thread() {
        let replies = Arc::new(PaneReplies::default());
        let page = Arc::clone(&replies);
        let answer = ask_with(
            &replies,
            move |id| {
                let id = id.to_string();
                thread::spawn(move || {
                    page.settle(&id, json!({ "ok": true, "number": 12, "title": "Fix it" }));
                });
                Ok(())
            },
            LONG,
        );
        let fields = answer.unwrap();
        assert_eq!(fields.get("number"), Some(&json!(12)));
        assert!(fields.get("ok").is_none());
    }

    #[test]
    fn a_failed_emit_answers_at_once() {
        let replies = PaneReplies::default();
        let answer = ask_with(&replies, |_| Err("no window".into()), LONG);
        assert_eq!(answer, Err(NO_ANSWER.to_string()));
        assert!(replies.waiting.lock_or_recover().is_empty());
    }

    #[test]
    fn reads_page_answers() {
        assert_eq!(read_answer(json!({ "ok": true })), Ok(Map::new()));
        assert_eq!(
            read_answer(json!({ "ok": false, "message": "Not in the 50 most recent." })),
            Err("Not in the 50 most recent.".to_string())
        );
        for bad in [
            json!({ "ok": false }),
            json!({ "ok": "yes" }),
            json!([1]),
            json!(null),
            json!({ "ok": false, "message": " " }),
        ] {
            assert_eq!(read_answer(bad), Err(UNREADABLE.to_string()));
        }
    }

    #[test]
    fn the_payload_carries_the_command_and_its_reply_id() {
        let command = CliCommand {
            pty_id: 4,
            collapsed: false,
            tab: false,
            action: CliAction::Ports,
        };
        assert_eq!(
            serde_json::to_value(WithReply {
                command: &command,
                reply_id: "r1"
            })
            .unwrap(),
            json!({ "ptyId": 4, "collapsed": false, "tab": false, "action": { "kind": "ports" }, "replyId": "r1" })
        );
    }
}
