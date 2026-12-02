//! The schema tree's metadata sessions (docs/design/database.md section 3.36): one per
//! (connection, database), shared by every pane on that connection and never a pane's own, so a
//! long query does not block browsing. Opened on demand, closed after `METADATA_IDLE` unused, and
//! dropped when the saved connection changes or goes away.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::super::{ConnectionRecord, Engine, SchemaNode, Session};
use super::auth::{self, OpenError};
use super::state::DatabaseState;
use crate::lock::LockExt;

pub const METADATA_IDLE: Duration = Duration::from_secs(5 * 60);

/// The connection id and the database, None for the record's own.
type Key = (String, Option<String>);

struct Entry {
    session: Arc<dyn Session>,
    /// The record it was opened with, so an edit to the connection reopens it.
    record: ConnectionRecord,
    last_used: Instant,
}

#[derive(Default)]
pub struct Metadata {
    entries: Mutex<HashMap<Key, Entry>>,
}

impl Metadata {
    /// The live session for `key`, if it was opened with `record`. One opened with an older
    /// record is closed.
    fn take_current(&self, key: &Key, record: &ConnectionRecord, now: Instant) -> Option<Arc<dyn Session>> {
        let stale = {
            let mut entries = self.entries.lock_or_recover();
            match entries.get_mut(key) {
                Some(entry) if entry.record == *record => {
                    entry.last_used = now;
                    return Some(entry.session.clone());
                }
                Some(_) => entries.remove(key),
                None => None,
            }
        };
        if let Some(stale) = stale {
            stale.session.close();
        }
        None
    }

    fn insert(&self, key: Key, record: ConnectionRecord, session: Arc<dyn Session>, now: Instant) {
        let replaced = self.entries.lock_or_recover().insert(key, Entry { session, record, last_used: now });
        if let Some(replaced) = replaced {
            replaced.session.close();
        }
    }

    /// Closes `session` if it is still the one kept for `key`.
    fn discard(&self, key: &Key, session: &Arc<dyn Session>) {
        let removed = {
            let mut entries = self.entries.lock_or_recover();
            match entries.get(key) {
                Some(entry) if Arc::ptr_eq(&entry.session, session) => entries.remove(key),
                _ => None,
            }
        };
        if let Some(removed) = removed {
            removed.session.close();
        }
    }

    /// Closes the sessions unused for `METADATA_IDLE` as of `now`.
    pub fn sweep(&self, now: Instant) {
        self.close_where(|entry| now.saturating_duration_since(entry.last_used) >= METADATA_IDLE);
    }

    /// Closes the sessions whose connection is no longer in `records`, or differs from it.
    pub fn retain_records(&self, records: &[ConnectionRecord]) {
        self.close_where(|entry| !records.iter().any(|r| *r == entry.record));
    }

    fn close_where(&self, mut close: impl FnMut(&Entry) -> bool) {
        let closing: Vec<Entry> = {
            let mut entries = self.entries.lock_or_recover();
            let keys: Vec<Key> = entries.iter().filter(|(_, e)| close(e)).map(|(k, _)| k.clone()).collect();
            keys.iter().filter_map(|k| entries.remove(k)).collect()
        };
        for entry in closing {
            entry.session.close();
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.lock_or_recover().len()
    }
}

impl DatabaseState {
    /// The children of the schema node at `path`, on the metadata session for the record and
    /// `database`. Credentials resolve as a connect's do, minus a typed password: memory, then
    /// `stored`. A kept session that fails is replaced once, since it may have dropped.
    pub fn schema(
        &self,
        record: ConnectionRecord,
        database: Option<String>,
        path: &[String],
        stored: impl FnOnce(&str) -> Option<String>,
        now: Instant,
    ) -> Result<Vec<SchemaNode>, String> {
        // MySQL's schema queries name the database in the path, so one session serves them all.
        let database = database.filter(|d| !d.trim().is_empty() && record.engine != Engine::Mysql);
        let key: Key = (record.id.clone(), database.clone());
        if let Some(session) = self.metadata.take_current(&key, &record, now) {
            match session.schema(path) {
                Ok(nodes) => return Ok(nodes),
                Err(_) => self.metadata.discard(&key, &session),
            }
        }
        let auth = auth::resolve(&record, None, || self.remembered(&record.id), stored)?;
        let session: Arc<dyn Session> =
            Arc::from(self.open_with(&record, &auth, database).map_err(OpenError::for_connect)?);
        self.metadata.insert(key, record, session.clone(), now);
        session.schema(path)
    }
}
