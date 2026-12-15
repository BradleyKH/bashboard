//! Server messages and row counts for the SQL Server engine (docs/design/database.md section
//! 3.36). tiberius reads INFO tokens (`PRINT`, warnings), DONE tokens (rows affected), and
//! transaction ENVCHANGE tokens but its query stream skips them; it only logs each through
//! `tracing` as it decodes it, INFO and ENVCHANGE at DEBUG and DONE at TRACE. So the session
//! thread runs under this subscriber, which keeps those events in the order they were read,
//! between the stream's items, while a run is armed.

use std::fmt::{self, Write as _};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Event, Level, Metadata, Subscriber};

/// Where tiberius decodes tokens and logs each one.
const TOKEN_TARGET: &str = "tiberius::tds::stream::token";
/// PRINT and RAISERROR text is at most 8,000 bytes; the room is for the UTF-8 of `nvarchar`.
const MESSAGE_LIMIT: usize = 16 * 1024;
/// Enough to tell a DONE token from the row tokens logged at the same level, so a row is never
/// formatted in full.
const TRACE_LIMIT: usize = 96;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Captured {
    /// An INFO token's text: `PRINT`, a low-severity `RAISERROR`, a warning.
    Message(String),
    /// A DONE token, with its row count when the server set one.
    Done { count: Option<u64> },
    /// A transaction began (true) or ended (false).
    Transaction(bool),
    /// The session moved to this database (a `USE` in a script).
    Database(String),
}

#[derive(Default)]
pub struct Capture {
    armed: AtomicBool,
    events: Mutex<Vec<Captured>>,
}

impl Capture {
    /// Starts or stops keeping events. Disarmed, the engine's own catalog and `@@TRANCOUNT`
    /// queries leave nothing behind.
    pub fn arm(&self, on: bool) {
        self.armed.store(on, Ordering::SeqCst);
    }

    pub fn take(&self) -> Vec<Captured> {
        std::mem::take(&mut *self.events.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn push(&self, event: Captured) {
        self.events.lock().unwrap_or_else(|e| e.into_inner()).push(event);
    }
}

/// The subscriber the session thread installs as its default.
pub fn dispatch(capture: Arc<Capture>) -> tracing::Dispatch {
    tracing::Dispatch::new(TokenSubscriber(capture))
}

struct TokenSubscriber(Arc<Capture>);

impl Subscriber for TokenSubscriber {
    fn register_callsite(&self, metadata: &'static Metadata<'static>) -> Interest {
        if metadata.is_event() && metadata.target() == TOKEN_TARGET {
            Interest::sometimes()
        } else {
            Interest::never()
        }
    }

    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.target() == TOKEN_TARGET
            && matches!(*metadata.level(), Level::DEBUG | Level::TRACE)
            && self.0.armed.load(Ordering::SeqCst)
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let info = *event.metadata().level() == Level::DEBUG;
        let mut visitor = MessageVisitor(Limited::new(if info { MESSAGE_LIMIT } else { TRACE_LIMIT }));
        event.record(&mut visitor);
        let text = visitor.0.text;
        let captured = if info { classify_info(text) } else { parse_done(&text).map(|count| Captured::Done { count }) };
        if let Some(captured) = captured {
            self.0.push(captured);
        }
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// DEBUG events are both server messages and tiberius's descriptions of ENVCHANGE tokens; the
/// latter have fixed wording (its `Display for TokenEnvChange`), and only the transaction and
/// database ones matter here.
fn classify_info(text: String) -> Option<Captured> {
    // "Database change from 'old' to 'new'": the session moved to the second name.
    if let Some(change) = text.strip_prefix("Database change from '") {
        let name = change.split_once("' to '")?.1.strip_suffix('\'')?;
        return Some(Captured::Database(name.to_string()));
    }
    const ENV_CHANGES: [&str; 5] = [
        "Packet size change from '",
        "SQL collation change",
        "Server requested routing to a new address: ",
        "Fallback mirror server: `",
        "Ignored env change: `",
    ];
    match text.as_str() {
        "Begin transaction" => Some(Captured::Transaction(true)),
        "Commit transaction" | "Rollback transaction" | "Defect transaction" => Some(Captured::Transaction(false)),
        t if ENV_CHANGES.iter().any(|p| t.starts_with(p)) => None,
        _ => Some(Captured::Message(text)),
    }
}

/// Reads tiberius's `Display for TokenDone`: `Done with status BitFlags<DoneStatus>(0b10000,
/// Count) (3 rows left)`, where the count is the rows the statement affected (not rows left) and
/// is meaningful only with the `Count` flag. None for any other text.
pub fn parse_done(text: &str) -> Option<Option<u64>> {
    let rest = text.strip_prefix("Done with status ")?;
    let (flags, count) = match rest.rsplit_once(" (") {
        Some((flags, tail)) if tail.ends_with(" rows left)") || tail.ends_with(" row left)") => {
            let number = tail.split(' ').next()?;
            (flags, number.parse::<u64>().ok()?)
        }
        _ => (rest, 0),
    };
    let counted = flags.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| word == "Count");
    Some(counted.then_some(count))
}

struct MessageVisitor(Limited);

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            // Stops early once past the limit, which `Limited` reports as a write error.
            let _ = write!(self.0, "{value:?}");
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            let _ = self.0.write_str(value);
        }
    }
}

/// A string that refuses writes past a limit, so formatting a large value stops early.
struct Limited {
    text: String,
    limit: usize,
}

impl Limited {
    fn new(limit: usize) -> Self {
        Limited { text: String::new(), limit }
    }
}

impl fmt::Write for Limited {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = self.limit.saturating_sub(self.text.len());
        if s.len() <= room {
            self.text.push_str(s);
            return Ok(());
        }
        let mut end = room;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        self.text.push_str(&s[..end]);
        Err(fmt::Error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_done_tokens() {
        assert_eq!(parse_done("Done with status BitFlags<DoneStatus>(0b10000, Count) (3 rows left)"), Some(Some(3)));
        assert_eq!(parse_done("Done with status BitFlags<DoneStatus>(0b10000, Count) (1 row left)"), Some(Some(1)));
        assert_eq!(parse_done("Done with status BitFlags<DoneStatus>(0b10000, Count)"), Some(Some(0)));
        assert_eq!(parse_done("Done with status BitFlags<DoneStatus>(0b10001, More | Count) (2 rows left)"), Some(Some(2)));
        assert_eq!(parse_done("Done with status BitFlags<DoneStatus>(0b0)"), Some(None));
        assert_eq!(parse_done("Done with status BitFlags<DoneStatus>(0b1, More) (5 rows left)"), Some(None));
        assert_eq!(parse_done("TokenRow { data: [] }"), None);
    }

    #[test]
    fn info_events_split_into_messages_and_transactions() {
        assert_eq!(classify_info("hello".into()), Some(Captured::Message("hello".into())));
        assert_eq!(classify_info("Begin transaction".into()), Some(Captured::Transaction(true)));
        assert_eq!(classify_info("Rollback transaction".into()), Some(Captured::Transaction(false)));
        assert_eq!(
            classify_info("Database change from 'tempdb' to 'master'".into()),
            Some(Captured::Database("master".into()))
        );
        assert_eq!(classify_info("Packet size change from '4096' to '8000'".into()), None);
        assert_eq!(classify_info("Changed database context to 'tempdb'.".into()), Some(Captured::Message("Changed database context to 'tempdb'.".into())));
    }

    #[test]
    fn limited_formatting_stops_at_the_limit() {
        let mut limited = Limited::new(5);
        assert!(write!(limited, "{:?}", "abcdefgh").is_err());
        assert_eq!(limited.text, "\"abcd");
    }

    #[test]
    fn a_thread_default_subscriber_sees_events_only_while_armed() {
        let capture = Arc::new(Capture::default());
        tracing::dispatcher::with_default(&dispatch(capture.clone()), || {
            tracing::event!(target: "tiberius::tds::stream::token", Level::DEBUG, "{}", "before");
            capture.arm(true);
            tracing::event!(target: "tiberius::tds::stream::token", Level::DEBUG, "{}", "printed");
            tracing::event!(target: "tiberius::tds::stream::token", Level::TRACE, "{}", "Done with status BitFlags<DoneStatus>(0b10000, Count) (2 rows left)");
            tracing::event!(target: "tiberius::tds::stream::token", Level::TRACE, message = ?vec![0u8; 10_000]);
            tracing::event!(target: "elsewhere", Level::DEBUG, "{}", "ignored");
        });
        assert_eq!(
            capture.take(),
            vec![Captured::Message("printed".into()), Captured::Done { count: Some(2) }]
        );
    }
}
