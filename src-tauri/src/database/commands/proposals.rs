//! Connections proposed by `bb db add` and `bb db import` (docs/design/database.md section 3.36):
//! each waits in the core, with any password it carried, until the page saves or cancels it in
//! the connection dialog, or it sits idle for `PROPOSAL_IDLE`. The page only ever sees the
//! `ProposalView`, which has no password. It takes no `AppHandle`, so its logic is tested directly.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::super::conn_string::{apply_tag, Parsed};
use super::super::{ConnectionRecord, Secret, Tag};
use super::state::DatabaseState;
use crate::lock::LockExt;

/// How long a proposal waits untouched before it is cancelled and its password wiped.
pub const PROPOSAL_IDLE: Duration = Duration::from_secs(10 * 60);

const GONE: &str = "That proposed connection is no longer open.";

/// How a proposal ended, for the `bb` command waiting on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Saved { id: String, name: String },
    Cancelled,
}

/// A proposal as the page receives it in `db://proposal`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalView {
    pub proposal_id: String,
    pub draft: ConnectionRecord,
    pub password_found: bool,
    pub ignored: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub engine_guessed: bool,
}

/// What a caller may read from a proposal without settling it.
pub struct Peek {
    pub draft: ConnectionRecord,
    pub password: Option<Arc<Secret>>,
    /// The connection ids the password was attached under for Test.
    pub attached: Vec<String>,
}

struct Entry {
    seq: u64,
    draft: ConnectionRecord,
    password: Option<Arc<Secret>>,
    ignored: Vec<String>,
    source: Option<String>,
    engine_guessed: bool,
    touched: Instant,
    waiter: Option<Sender<Outcome>>,
    attached: Vec<String>,
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry")
            .field("seq", &self.seq)
            .field("draft", &self.draft)
            .field("password", &self.password.as_ref().map(|_| "<hidden>"))
            .field("ignored", &self.ignored)
            .field("source", &self.source)
            .field("engine_guessed", &self.engine_guessed)
            .field("attached", &self.attached)
            .finish()
    }
}

impl Entry {
    fn view(&self, proposal_id: &str) -> ProposalView {
        ProposalView {
            proposal_id: proposal_id.to_string(),
            draft: self.draft.clone(),
            password_found: self.password.is_some(),
            ignored: self.ignored.clone(),
            source: self.source.clone(),
            engine_guessed: self.engine_guessed,
        }
    }
}

#[derive(Default)]
pub struct Proposals {
    entries: Mutex<HashMap<String, Entry>>,
    next: AtomicU64,
}

impl Proposals {
    /// Holds a parsed connection as a proposal. A tag goes through `apply_tag`, so a `prod`
    /// proposal starts read-only.
    pub fn propose(
        &self,
        parsed: Parsed,
        source: Option<String>,
        tag: Option<Tag>,
    ) -> ProposalView {
        let Parsed {
            mut record,
            password,
            ignored,
            engine_guessed,
        } = parsed;
        if let Some(tag) = tag {
            apply_tag(&mut record, tag);
        }
        let seq = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let id = format!("proposal-{seq}");
        let entry = Entry {
            seq,
            draft: record,
            password: password.map(Arc::new),
            ignored,
            source,
            engine_guessed,
            touched: Instant::now(),
            waiter: None,
            attached: Vec::new(),
        };
        let view = entry.view(&id);
        self.entries.lock_or_recover().insert(id, entry);
        view
    }

    /// A receiver for the proposal's outcome, replacing any earlier waiter. For an id already
    /// settled or swept, the receiver's sender is gone, so `recv` fails at once.
    pub fn wait(&self, proposal_id: &str) -> Receiver<Outcome> {
        let (tx, rx) = mpsc::channel();
        if let Some(entry) = self.entries.lock_or_recover().get_mut(proposal_id) {
            entry.waiter = Some(tx);
        }
        rx
    }

    /// Reads a proposal's draft and password, leaving it open, and counts as activity.
    pub fn peek(&self, proposal_id: &str) -> Result<Peek, String> {
        let mut entries = self.entries.lock_or_recover();
        let entry = entries.get_mut(proposal_id).ok_or(GONE)?;
        entry.touched = Instant::now();
        Ok(Peek {
            draft: entry.draft.clone(),
            password: entry.password.clone(),
            attached: entry.attached.clone(),
        })
    }

    /// Records that the proposal's password was remembered under `connection_id` for Test, so
    /// settling or sweeping it can forget that copy.
    pub fn note_attached(&self, proposal_id: &str, connection_id: &str) {
        if let Some(entry) = self.entries.lock_or_recover().get_mut(proposal_id) {
            if !entry.attached.iter().any(|id| id == connection_id) {
                entry.attached.push(connection_id.to_string());
            }
        }
    }

    /// Ends a proposal and wakes its waiter: saved as `(connection id, name)`, or cancelled
    /// with `None`. A saved proposal's password must already be stored, since this drops it.
    /// Returns false for an id already settled or swept.
    pub fn settle(&self, proposal_id: &str, saved: Option<(String, String)>) -> bool {
        let Some(entry) = self.entries.lock_or_recover().remove(proposal_id) else {
            return false;
        };
        if let Some(waiter) = &entry.waiter {
            let outcome = match saved {
                Some((id, name)) => Outcome::Saved { id, name },
                None => Outcome::Cancelled,
            };
            let _ = waiter.send(outcome);
        }
        true
    }

    /// The open proposals, oldest first, for a page that missed their event.
    pub fn pending(&self) -> Vec<ProposalView> {
        let entries = self.entries.lock_or_recover();
        let mut open: Vec<(&String, &Entry)> = entries.iter().collect();
        open.sort_by_key(|(_, e)| e.seq);
        open.into_iter().map(|(id, e)| e.view(id)).collect()
    }

    /// Cancels proposals idle for `PROPOSAL_IDLE`, waking their waiters, and returns each one's
    /// attached ids and password so the copies attached for Test can be forgotten too.
    pub fn sweep(&self, now: Instant) -> Vec<(Vec<String>, Arc<Secret>)> {
        let expired: Vec<Entry> = {
            let mut entries = self.entries.lock_or_recover();
            let ids: Vec<String> = entries
                .iter()
                .filter(|(_, e)| now.saturating_duration_since(e.touched) >= PROPOSAL_IDLE)
                .map(|(id, _)| id.clone())
                .collect();
            ids.iter().filter_map(|id| entries.remove(id)).collect()
        };
        expired
            .into_iter()
            .filter_map(|entry| {
                if let Some(waiter) = &entry.waiter {
                    let _ = waiter.send(Outcome::Cancelled);
                }
                entry.password.map(|p| (entry.attached, p))
            })
            .collect()
    }

    #[cfg(test)]
    pub(super) fn age(&self, proposal_id: &str, by: Duration) {
        if let Some(entry) = self.entries.lock_or_recover().get_mut(proposal_id) {
            entry.touched -= by;
        }
    }
}

/// Settles a proposal for `db_proposal_settle`. Saving stores the password first, through
/// `store(connection_id, user, password)` when `save_password`, else in the session's
/// remembered passwords, and only then settles, which wakes `bb`: a store that fails (including
/// `NEEDS_FILE_PERMISSION`) leaves the proposal open for the page to retry or cancel.
pub(super) fn settle_proposal(
    proposals: &Proposals,
    state: &DatabaseState,
    proposal_id: &str,
    saved: Option<(String, String)>,
    save_password: bool,
    store: impl FnOnce(&str, &str, &Secret) -> Result<(), String>,
) -> Result<(), String> {
    let Peek {
        draft,
        password,
        attached,
    } = proposals.peek(proposal_id)?;
    let Some((connection_id, name)) = saved else {
        if let Some(password) = &password {
            for id in &attached {
                state.forget_remembered(id, password);
            }
        }
        proposals.settle(proposal_id, None);
        return Ok(());
    };
    if let Some(password) = &password {
        if save_password {
            let user = draft
                .user
                .as_deref()
                .filter(|u| !u.trim().is_empty())
                .unwrap_or(super::FALLBACK_USER);
            store(&connection_id, user, password)?;
            // The store is now the password's source; a remembered copy would shadow it.
            state.forget_password(&connection_id);
        } else {
            state.remember_password(&connection_id, password.clone());
        }
        for id in attached.iter().filter(|id| **id != connection_id) {
            state.forget_remembered(id, password);
        }
    }
    proposals.settle(proposal_id, Some((connection_id, name)));
    Ok(())
}

/// Remembers a proposal's password for the session, so the dialog's Test can connect before
/// Save: under `connection_id` when the dialog updates an existing connection, else under the
/// draft's id.
pub(super) fn attach_proposal(
    proposals: &Proposals,
    state: &DatabaseState,
    proposal_id: &str,
    connection_id: Option<&str>,
) -> Result<(), String> {
    let Peek {
        draft, password, ..
    } = proposals.peek(proposal_id)?;
    if let Some(password) = password {
        let id = connection_id.unwrap_or(&draft.id);
        state.remember_password(id, password);
        proposals.note_attached(proposal_id, id);
    }
    Ok(())
}

/// The idle sweep: cancels stale proposals and forgets any password they attached for Test.
pub(super) fn sweep_proposals(proposals: &Proposals, state: &DatabaseState, now: Instant) {
    for (attached, password) in proposals.sweep(now) {
        for id in &attached {
            state.forget_remembered(id, &password);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{Auth, Engine};

    fn parsed(password: Option<&str>) -> Parsed {
        Parsed {
            record: ConnectionRecord {
                id: "draft".into(),
                name: "Orders".into(),
                engine: Engine::Postgres,
                host: Some("db.example".into()),
                port: None,
                database: Some("orders".into()),
                user: Some("me".into()),
                path: None,
                auth: Some(Auth::Password),
                token_command: None,
                save_password: false,
                tls: None,
                read_only: false,
                agent_access: false,
                tag: Tag::None,
                color: None,
            },
            password: password.map(|p| Secret::new(p.into())),
            ignored: vec!["Pooling".into()],
            engine_guessed: false,
        }
    }

    fn held(state: &DatabaseState, id: &str) -> Option<String> {
        state.remembered(id).map(|s| s.expose())
    }

    type Stored = Arc<Mutex<Vec<(String, String, String)>>>;

    fn store_into(stored: &Stored) -> impl FnOnce(&str, &str, &Secret) -> Result<(), String> + '_ {
        move |id, user, password| {
            stored
                .lock()
                .unwrap()
                .push((id.into(), user.into(), password.expose()));
            Ok(())
        }
    }

    fn never_store(_: &str, _: &str, _: &Secret) -> Result<(), String> {
        panic!("nothing should be stored")
    }

    fn saved_as(id: &str) -> Option<(String, String)> {
        Some((id.to_string(), "Orders".to_string()))
    }

    #[test]
    fn a_proposal_is_held_with_its_view_and_listed_as_pending() {
        let proposals = Proposals::default();
        let first = proposals.propose(parsed(Some("pw")), Some("bb db add".into()), None);
        let second = proposals.propose(parsed(None), None, None);
        assert_ne!(first.proposal_id, second.proposal_id);
        assert!(first.password_found);
        assert!(!second.password_found);
        assert_eq!(first.ignored, vec!["Pooling".to_string()]);
        assert_eq!(first.source.as_deref(), Some("bb db add"));
        assert_eq!(proposals.pending(), vec![first, second]);
    }

    #[test]
    fn the_serialized_view_has_no_password() {
        let proposals = Proposals::default();
        let view = proposals.propose(parsed(Some("hunter2-secret")), None, None);
        let json = serde_json::to_string(&view).unwrap();
        assert!(!json.contains("hunter2-secret"), "{json}");
        assert!(json.contains("\"passwordFound\":true"), "{json}");
        assert!(json.contains("\"proposalId\""), "{json}");
        assert!(!json.contains("\"source\""), "{json}");
        let debug = format!("{:?}", proposals.entries.lock().unwrap());
        assert!(!debug.contains("hunter2-secret"), "{debug}");
    }

    #[test]
    fn a_prod_tag_makes_the_draft_read_only() {
        let proposals = Proposals::default();
        let view = proposals.propose(parsed(None), None, Some(Tag::Prod));
        assert_eq!(view.draft.tag, Tag::Prod);
        assert!(view.draft.read_only);
        let view = proposals.propose(parsed(None), None, Some(Tag::Dev));
        assert!(!view.draft.read_only);
    }

    #[test]
    fn saving_with_a_password_stores_it_then_wakes_the_waiter() {
        let (proposals, state) = (Proposals::default(), DatabaseState::default());
        let view = proposals.propose(parsed(Some("pw")), None, None);
        let waiter = proposals.wait(&view.proposal_id);
        let stored = Stored::default();
        settle_proposal(
            &proposals,
            &state,
            &view.proposal_id,
            saved_as("conn-1"),
            true,
            store_into(&stored),
        )
        .unwrap();
        assert_eq!(
            *stored.lock().unwrap(),
            vec![("conn-1".into(), "me".into(), "pw".into())]
        );
        assert_eq!(held(&state, "conn-1"), None);
        assert_eq!(
            waiter.recv().unwrap(),
            Outcome::Saved {
                id: "conn-1".into(),
                name: "Orders".into()
            }
        );
        assert!(proposals.pending().is_empty());
    }

    #[test]
    fn saving_without_save_password_remembers_it_for_the_session() {
        let (proposals, state) = (Proposals::default(), DatabaseState::default());
        let view = proposals.propose(parsed(Some("pw")), None, None);
        let waiter = proposals.wait(&view.proposal_id);
        settle_proposal(
            &proposals,
            &state,
            &view.proposal_id,
            saved_as("conn-1"),
            false,
            never_store,
        )
        .unwrap();
        assert_eq!(held(&state, "conn-1").as_deref(), Some("pw"));
        assert!(matches!(waiter.recv().unwrap(), Outcome::Saved { .. }));
    }

    #[test]
    fn saving_without_a_password_stores_nothing() {
        let (proposals, state) = (Proposals::default(), DatabaseState::default());
        let view = proposals.propose(parsed(None), None, None);
        let waiter = proposals.wait(&view.proposal_id);
        settle_proposal(
            &proposals,
            &state,
            &view.proposal_id,
            saved_as("conn-1"),
            true,
            never_store,
        )
        .unwrap();
        assert_eq!(held(&state, "conn-1"), None);
        assert!(matches!(waiter.recv().unwrap(), Outcome::Saved { .. }));
    }

    #[test]
    fn a_failed_store_leaves_the_proposal_open_and_the_waiter_asleep() {
        let (proposals, state) = (Proposals::default(), DatabaseState::default());
        let view = proposals.propose(parsed(Some("pw")), None, None);
        let waiter = proposals.wait(&view.proposal_id);
        let needs = crate::credential_store::NEEDS_FILE_PERMISSION.to_string();
        let error = settle_proposal(
            &proposals,
            &state,
            &view.proposal_id,
            saved_as("conn-1"),
            true,
            |_, _, _| Err(needs.clone()),
        );
        assert_eq!(error, Err(needs));
        assert!(waiter.try_recv().is_err());
        assert_eq!(held(&state, "conn-1"), None);
        assert_eq!(proposals.pending(), vec![view.clone()]);
        let stored = Stored::default();
        settle_proposal(
            &proposals,
            &state,
            &view.proposal_id,
            saved_as("conn-1"),
            true,
            store_into(&stored),
        )
        .unwrap();
        assert_eq!(stored.lock().unwrap().len(), 1);
        assert!(matches!(waiter.recv().unwrap(), Outcome::Saved { .. }));
    }

    #[test]
    fn cancelling_wakes_the_waiter_and_a_second_settle_finds_nothing() {
        let (proposals, state) = (Proposals::default(), DatabaseState::default());
        let view = proposals.propose(parsed(Some("pw")), None, None);
        let waiter = proposals.wait(&view.proposal_id);
        settle_proposal(
            &proposals,
            &state,
            &view.proposal_id,
            None,
            false,
            never_store,
        )
        .unwrap();
        assert_eq!(waiter.recv().unwrap(), Outcome::Cancelled);
        assert!(settle_proposal(
            &proposals,
            &state,
            &view.proposal_id,
            None,
            false,
            never_store
        )
        .is_err());
    }

    #[test]
    fn waiting_on_an_unknown_proposal_ends_at_once() {
        assert!(Proposals::default().wait("proposal-404").recv().is_err());
    }

    #[test]
    fn attach_then_cancel_forgets_the_attached_password() {
        let (proposals, state) = (Proposals::default(), DatabaseState::default());
        let view = proposals.propose(parsed(Some("pw")), None, None);
        attach_proposal(&proposals, &state, &view.proposal_id, None).unwrap();
        assert_eq!(held(&state, "draft").as_deref(), Some("pw"));
        settle_proposal(
            &proposals,
            &state,
            &view.proposal_id,
            None,
            false,
            never_store,
        )
        .unwrap();
        assert_eq!(held(&state, "draft"), None);
    }

    #[test]
    fn attach_under_an_existing_connection_and_cancel_keeps_a_password_typed_since() {
        let (proposals, state) = (Proposals::default(), DatabaseState::default());
        let view = proposals.propose(parsed(Some("pw")), None, None);
        attach_proposal(&proposals, &state, &view.proposal_id, Some("existing")).unwrap();
        assert_eq!(held(&state, "existing").as_deref(), Some("pw"));
        assert_eq!(held(&state, "draft"), None);
        state.remember_password("existing", Arc::new(Secret::new("typed".into())));
        settle_proposal(
            &proposals,
            &state,
            &view.proposal_id,
            None,
            false,
            never_store,
        )
        .unwrap();
        assert_eq!(held(&state, "existing").as_deref(), Some("typed"));
    }

    #[test]
    fn attach_under_an_existing_connection_then_cancel_forgets_it() {
        let (proposals, state) = (Proposals::default(), DatabaseState::default());
        let view = proposals.propose(parsed(Some("pw")), None, None);
        attach_proposal(&proposals, &state, &view.proposal_id, Some("existing")).unwrap();
        settle_proposal(
            &proposals,
            &state,
            &view.proposal_id,
            None,
            false,
            never_store,
        )
        .unwrap();
        assert_eq!(held(&state, "existing"), None);
    }

    #[test]
    fn saving_under_another_id_forgets_the_copy_attached_under_the_draft() {
        let (proposals, state) = (Proposals::default(), DatabaseState::default());
        let view = proposals.propose(parsed(Some("pw")), None, None);
        attach_proposal(&proposals, &state, &view.proposal_id, None).unwrap();
        settle_proposal(
            &proposals,
            &state,
            &view.proposal_id,
            saved_as("conn-1"),
            false,
            never_store,
        )
        .unwrap();
        assert_eq!(held(&state, "draft"), None);
        assert_eq!(held(&state, "conn-1").as_deref(), Some("pw"));
    }

    #[test]
    fn an_idle_proposal_is_swept_as_cancelled_and_its_password_forgotten() {
        let (proposals, state) = (Proposals::default(), DatabaseState::default());
        let stale = proposals.propose(parsed(Some("pw")), None, None);
        let fresh = proposals.propose(parsed(None), None, None);
        let waiter = proposals.wait(&stale.proposal_id);
        attach_proposal(&proposals, &state, &stale.proposal_id, None).unwrap();
        proposals.age(&stale.proposal_id, PROPOSAL_IDLE - Duration::from_secs(1));
        sweep_proposals(&proposals, &state, Instant::now());
        assert!(waiter.try_recv().is_err());
        proposals.age(&stale.proposal_id, Duration::from_secs(1));
        sweep_proposals(&proposals, &state, Instant::now());
        assert_eq!(waiter.recv().unwrap(), Outcome::Cancelled);
        assert_eq!(held(&state, "draft"), None);
        assert_eq!(proposals.pending(), vec![fresh]);
    }
}
