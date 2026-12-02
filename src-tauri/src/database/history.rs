//! The Database pane's query history (docs/design/database.md section 3.36): every run from a
//! pane or from `bb db query`, kept per connection as JSON Lines in
//! `<config>/query-history/<connectionId>.jsonl`, oldest first, newest 500 kept.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::RunEvent;
use super::commands::Emit;
use crate::atomic_file::{private_dir, write_atomic_private};
use crate::lock::LockExt;

const SUBDIR: &str = "query-history";
/// Entries kept per connection.
const KEEP: usize = 500;
/// Lines the file may reach before it is cut back to `KEEP`, so most runs only append.
const TRIM_AT: usize = 600;
const ERROR_CHARS: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Pane,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    /// Epoch milliseconds when the run started.
    pub at: u64,
    pub source: Source,
    pub sql: String,
    pub database: Option<String>,
    pub rows: Option<u64>,
    pub error: Option<String>,
    pub elapsed_ms: Option<u64>,
    pub cancelled: bool,
}

/// Writes one finished entry for a connection id. Production writes on a thread of its own
/// (`persist_to`); tests collect.
pub type Persist = Arc<dyn Fn(&str, HistoryEntry) + Send + Sync>;

/// One lock for every history file: appends are rare and small, and it keeps a trim's rewrite
/// from racing another run's append or a clear.
static FILES: Mutex<()> = Mutex::new(());

fn history_path(dir: &Path, connection_id: &str) -> Result<PathBuf, String> {
    crate::workspace::id_path_ext(dir, SUBDIR, connection_id, "jsonl")
}

fn parse_lines(text: &str) -> Vec<HistoryEntry> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn read_file(path: &Path) -> Result<Vec<HistoryEntry>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(parse_lines(&text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("Could not read the query history: {e}")),
    }
}

fn to_lines(entries: &[HistoryEntry]) -> Result<String, String> {
    let mut text = String::new();
    for entry in entries {
        text.push_str(&serde_json::to_string(entry).map_err(|e| e.to_string())?);
        text.push('\n');
    }
    Ok(text)
}

/// The connection's history, newest first. A line that does not parse is skipped.
pub fn read(dir: &Path, connection_id: &str) -> Result<Vec<HistoryEntry>, String> {
    let path = history_path(dir, connection_id)?;
    let _held = FILES.lock_or_recover();
    let mut entries = read_file(&path)?;
    entries.reverse();
    Ok(entries)
}

/// Adds an entry. One whose trimmed SQL matches the newest entry's replaces it, so running the
/// same text again does not fill the list; blank SQL is never kept.
pub fn append(dir: &Path, connection_id: &str, entry: HistoryEntry) -> Result<(), String> {
    if entry.sql.trim().is_empty() {
        return Ok(());
    }
    let path = history_path(dir, connection_id)?;
    let _held = FILES.lock_or_recover();
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.to_string()),
    };
    let lines = text.lines().filter(|l| !l.trim().is_empty()).count();
    let mut entries = parse_lines(&text);
    let duplicate = entries
        .last()
        .is_some_and(|last| last.sql.trim() == entry.sql.trim());
    if duplicate || lines + 1 > TRIM_AT {
        if duplicate {
            entries.pop();
        }
        entries.push(entry);
        let skip = entries.len().saturating_sub(KEEP);
        return write_atomic_private(&path, to_lines(&entries[skip..])?);
    }
    if let Some(parent) = path.parent() {
        private_dir(parent)?;
    }
    let line = to_lines(std::slice::from_ref(&entry))?;
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path).map_err(|e| e.to_string())?;
    // A file cut off mid-line (a crash during an append) would glue this entry onto the torn
    // one, losing both; starting a fresh line costs only the torn one.
    let prefix = if !text.is_empty() && !text.ends_with('\n') {
        "\n"
    } else {
        ""
    };
    file.write_all(format!("{prefix}{line}").as_bytes())
        .map_err(|e| e.to_string())
}

/// Removes the connection's history. A missing file is not an error.
pub fn clear(dir: &Path, connection_id: &str) -> Result<(), String> {
    let path = history_path(dir, connection_id)?;
    let _held = FILES.lock_or_recover();
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Could not clear the query history: {e}")),
    }
}

/// Deletes the history of every connection not in `keep`.
pub fn retain(dir: &Path, keep: &HashSet<String>) {
    let _held = FILES.lock_or_recover();
    let Ok(listing) = std::fs::read_dir(dir.join(SUBDIR)) else {
        return;
    };
    for entry in listing.flatten() {
        let path = entry.path();
        let orphan = path.extension().is_some_and(|x| x == "jsonl")
            && path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|id| !keep.contains(id));
        if orphan {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Persists under `dir` on a thread of its own, so the engine thread that emits `done` never
/// waits on the disk. A failed write is logged and the run is unaffected.
pub fn persist_to(dir: PathBuf) -> Persist {
    Arc::new(move |connection_id, entry| {
        let dir = dir.clone();
        let id = connection_id.to_string();
        let spawned = std::thread::Builder::new()
            .name("db-history".into())
            .spawn(move || {
                if let Err(e) = append(&dir, &id, entry) {
                    eprintln!(
                        "{} database: could not record query history: {e}",
                        crate::app_log::stamp()
                    );
                }
            });
        if let Err(e) = spawned {
            eprintln!(
                "{} database: could not record query history: {e}",
                crate::app_log::stamp()
            );
        }
    })
}

#[derive(Default)]
struct Tally {
    /// Each result set's latest row count, which already spans its fetch-mores.
    rows: HashMap<usize, u64>,
    error: Option<String>,
    recorded: bool,
}

struct Shared {
    persist: Persist,
    connection_id: String,
    at: u64,
    source: Source,
    sql: String,
    database: Option<String>,
    tally: Mutex<Tally>,
}

impl Shared {
    /// Writes the entry unless one was written already. The run's emit outlives it: Fetch more
    /// reuses the emit, and its own `done` must not add a second entry.
    fn finish(&self, elapsed_ms: Option<u64>, cancelled: bool, error: Option<&str>) {
        let entry = {
            let mut tally = self.tally.lock_or_recover();
            if tally.recorded {
                return;
            }
            tally.recorded = true;
            if tally.error.is_none() {
                tally.error = error.map(cut_error);
            }
            HistoryEntry {
                at: self.at,
                source: self.source,
                sql: self.sql.clone(),
                database: self.database.clone(),
                rows: (!tally.rows.is_empty()).then(|| tally.rows.values().sum()),
                error: tally.error.clone(),
                elapsed_ms,
                cancelled,
            }
        };
        (self.persist)(&self.connection_id, entry);
    }
}

fn cut_error(message: &str) -> String {
    message.chars().take(ERROR_CHARS).collect()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Records one run: wraps its emit to watch the events, writing one entry at the first `done`.
#[derive(Clone)]
pub struct Recorder(Arc<Shared>);

impl Recorder {
    /// None for blank SQL, which is never recorded. The run's start time is taken here.
    pub fn new(
        persist: Persist,
        connection_id: &str,
        source: Source,
        sql: &str,
        database: Option<String>,
    ) -> Option<Self> {
        if sql.trim().is_empty() {
            return None;
        }
        Some(Recorder(Arc::new(Shared {
            persist,
            connection_id: connection_id.to_string(),
            at: now_ms(),
            source,
            sql: sql.to_string(),
            database: database.filter(|d| !d.trim().is_empty()),
            tally: Mutex::new(Tally::default()),
        })))
    }

    /// Passes every event to `emit` unchanged, tallying it first.
    pub fn wrap(&self, emit: Emit) -> Emit {
        let shared = self.0.clone();
        Arc::new(move |event: RunEvent| {
            match &event {
                RunEvent::ResultStart { result_index, .. } => {
                    let mut tally = shared.tally.lock_or_recover();
                    if !tally.recorded {
                        tally.rows.entry(*result_index).or_insert(0);
                    }
                }
                RunEvent::ResultEnd {
                    result_index,
                    row_count,
                    ..
                } => {
                    let mut tally = shared.tally.lock_or_recover();
                    if !tally.recorded {
                        tally.rows.insert(*result_index, *row_count);
                    }
                }
                RunEvent::Error { message, .. } => {
                    let mut tally = shared.tally.lock_or_recover();
                    if !tally.recorded && tally.error.is_none() {
                        tally.error = Some(cut_error(message));
                    }
                }
                RunEvent::Done {
                    elapsed_ms,
                    cancelled,
                    ..
                } => {
                    shared.finish(Some(*elapsed_ms), *cancelled, None);
                }
                RunEvent::Rows { .. } | RunEvent::Message { .. } => {}
            }
            emit(event);
        })
    }

    /// Records a run that ended before the engine sent `done` (refused, or failed to start),
    /// unless it was recorded already.
    pub fn fail(&self, message: &str) {
        self.0.finish(None, false, Some(message));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bashboard-history-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn entry(sql: &str, at: u64) -> HistoryEntry {
        HistoryEntry {
            at,
            source: Source::Pane,
            sql: sql.into(),
            database: None,
            rows: None,
            error: None,
            elapsed_ms: Some(1),
            cancelled: false,
        }
    }

    fn sqls(entries: &[HistoryEntry]) -> Vec<&str> {
        entries.iter().map(|e| e.sql.as_str()).collect()
    }

    fn collecting() -> (Persist, Arc<Mutex<Vec<(String, HistoryEntry)>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let persist: Persist =
            Arc::new(move |id, entry| sink.lock_or_recover().push((id.to_string(), entry)));
        (persist, seen)
    }

    fn done(elapsed_ms: u64, cancelled: bool) -> RunEvent {
        RunEvent::Done {
            elapsed_ms,
            in_transaction: false,
            cancelled,
        }
    }

    #[test]
    fn appends_and_reads_newest_first_in_camel_case() {
        let dir = temp_dir("order");
        assert!(read(&dir, "c-1").unwrap().is_empty());
        append(&dir, "c-1", entry("select 1", 1)).unwrap();
        append(&dir, "c-1", entry("select 2", 2)).unwrap();
        append(&dir, "c-2", entry("other", 3)).unwrap();
        assert_eq!(sqls(&read(&dir, "c-1").unwrap()), ["select 2", "select 1"]);
        let text = std::fs::read_to_string(dir.join(SUBDIR).join("c-1.jsonl")).unwrap();
        assert!(
            text.contains("\"elapsedMs\":1") && text.contains("\"source\":\"pane\""),
            "{text}"
        );
        assert!(append(&dir, "../x", entry("x", 1)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn past_600_lines_the_file_is_cut_to_the_newest_500() {
        let dir = temp_dir("trim");
        for i in 0..TRIM_AT {
            append(&dir, "c", entry(&format!("q{i}"), i as u64)).unwrap();
        }
        assert_eq!(read(&dir, "c").unwrap().len(), TRIM_AT);
        append(&dir, "c", entry("last", 9999)).unwrap();
        let entries = read(&dir, "c").unwrap();
        assert_eq!(entries.len(), KEEP);
        assert_eq!(entries[0].sql, "last");
        assert_eq!(entries[KEEP - 1].sql, format!("q{}", TRIM_AT + 1 - KEEP));
        assert!(!dir.join(SUBDIR).join("c.jsonl.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_repeat_of_the_newest_sql_replaces_it_and_blank_sql_is_skipped() {
        let dir = temp_dir("dup");
        append(&dir, "c", entry("select 1", 1)).unwrap();
        append(&dir, "c", entry("select 2", 2)).unwrap();
        append(&dir, "c", entry("  select 2\n", 3)).unwrap();
        append(&dir, "c", entry("   ", 4)).unwrap();
        let entries = read(&dir, "c").unwrap();
        assert_eq!(sqls(&entries), ["  select 2\n", "select 1"]);
        assert_eq!(entries[0].at, 3);
        // Only the newest entry collapses.
        append(&dir, "c", entry("select 1", 5)).unwrap();
        assert_eq!(read(&dir, "c").unwrap().len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_malformed_line_is_skipped() {
        let dir = temp_dir("bad");
        append(&dir, "c", entry("select 1", 1)).unwrap();
        let path = dir.join(SUBDIR).join("c.jsonl");
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("{ not json\n[1,2]\n{\"at\":\"x\"}");
        std::fs::write(&path, text).unwrap();
        assert_eq!(sqls(&read(&dir, "c").unwrap()), ["select 1"]);
        // A torn last line does not swallow the next append.
        append(&dir, "c", entry("select 2", 2)).unwrap();
        assert_eq!(sqls(&read(&dir, "c").unwrap()), ["select 2", "select 1"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_and_retain_remove_files() {
        let dir = temp_dir("clear");
        clear(&dir, "c").unwrap();
        append(&dir, "a", entry("x", 1)).unwrap();
        append(&dir, "b", entry("x", 1)).unwrap();
        append(&dir, "c", entry("x", 1)).unwrap();
        clear(&dir, "c").unwrap();
        assert!(read(&dir, "c").unwrap().is_empty());
        retain(&dir, &HashSet::from(["a".to_string()]));
        assert_eq!(read(&dir, "a").unwrap().len(), 1);
        assert!(!dir.join(SUBDIR).join("b.jsonl").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_recorder_writes_once_across_a_fetch_more() {
        let (persist, seen) = collecting();
        let recorder =
            Recorder::new(persist, "c", Source::Pane, "select 1", Some("main".into())).unwrap();
        let passed = Arc::new(Mutex::new(0));
        let count = passed.clone();
        let emit = recorder.wrap(Arc::new(move |_| *count.lock_or_recover() += 1));
        emit(RunEvent::ResultStart {
            result_index: 0,
            columns: vec![],
        });
        emit(RunEvent::ResultEnd {
            result_index: 0,
            row_count: 100,
            more: true,
        });
        emit(done(12, false));
        // Fetch more reuses the emit.
        emit(RunEvent::ResultEnd {
            result_index: 0,
            row_count: 200,
            more: false,
        });
        emit(done(30, true));
        recorder.fail("late");
        assert_eq!(*passed.lock_or_recover(), 5);
        let seen = seen.lock_or_recover();
        assert_eq!(seen.len(), 1);
        let (id, e) = &seen[0];
        assert_eq!(id, "c");
        assert_eq!(
            (
                e.rows,
                e.elapsed_ms,
                e.cancelled,
                e.database.as_deref(),
                e.error.as_deref()
            ),
            (Some(100), Some(12), false, Some("main"), None)
        );
        assert!(e.at > 0);
    }

    #[test]
    fn the_recorder_sums_rows_and_keeps_the_first_error() {
        let (persist, seen) = collecting();
        let recorder = Recorder::new(
            persist,
            "c",
            Source::Agent,
            "select 1; select 2; boom",
            None,
        )
        .unwrap();
        let emit = recorder.wrap(Arc::new(|_| {}));
        emit(RunEvent::ResultStart {
            result_index: 0,
            columns: vec![],
        });
        emit(RunEvent::ResultEnd {
            result_index: 0,
            row_count: 3,
            more: false,
        });
        emit(RunEvent::ResultStart {
            result_index: 1,
            columns: vec![],
        });
        emit(RunEvent::ResultEnd {
            result_index: 1,
            row_count: 4,
            more: false,
        });
        let long = "x".repeat(400);
        emit(RunEvent::Error {
            message: long,
            code: None,
            offset: None,
        });
        emit(RunEvent::Error {
            message: "second".into(),
            code: None,
            offset: None,
        });
        emit(done(5, false));
        let seen = seen.lock_or_recover();
        let e = &seen[0].1;
        assert_eq!(e.source, Source::Agent);
        assert_eq!(e.rows, Some(7));
        assert_eq!(e.error.as_deref().map(str::len), Some(ERROR_CHARS));
    }

    #[test]
    fn no_result_set_is_null_rows_and_a_failure_records_its_message() {
        let (persist, seen) = collecting();
        let recorder =
            Recorder::new(persist.clone(), "c", Source::Agent, "update t", None).unwrap();
        recorder.fail("Agents can only read.");
        recorder.fail("again");
        assert!(Recorder::new(persist, "c", Source::Pane, " \n", None).is_none());
        let seen = seen.lock_or_recover();
        assert_eq!(seen.len(), 1);
        let e = &seen[0].1;
        assert_eq!(
            (e.rows, e.elapsed_ms, e.error.as_deref()),
            (None, None, Some("Agents can only read."))
        );
    }
}
