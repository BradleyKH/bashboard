//! The page's panes as `bb` sees them (docs/design/app.md section 3.37). The page owns the panes,
//! so it pushes a snapshot through `panes_set` whenever they change; `bb` is answered from that
//! snapshot and never waits on the page. What the core knows better is merged in on each read:
//! the ports each pty listens on, the coding agent sessions the roster binds to a pty, and the
//! process a shell is running.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use tauri::{AppHandle, Manager, State};

use crate::lock::LockExt;
use crate::pane_resolve::PaneEntry;
use crate::ports::{self, Listener};
use crate::pty::Ptys;
use crate::roster::{self, Roster};

#[derive(Default)]
pub struct PaneRegistry(Mutex<Vec<PaneEntry>>);

/// The page's latest snapshot of its panes, replacing the last one.
#[tauri::command]
pub fn panes_set(state: State<'_, PaneRegistry>, entries: Vec<PaneEntry>) {
    *state.0.lock_or_recover() = entries;
}

/// What the core knows about the ptys behind the page's terminals.
#[derive(Debug, Default)]
pub struct CoreFacts {
    /// Listening ports and their process's command per pty.
    pub listeners: HashMap<u32, Vec<Listener>>,
    /// Ptys a coding agent session runs in.
    pub agent_ptys: HashSet<u32>,
    /// The foreground job's process name per pty.
    pub jobs: HashMap<u32, String>,
}

/// The snapshot with the core's facts laid over it. A terminal runs an agent when either side
/// says so, since `bb term send` must refuse one even if the page has not caught up. The command
/// is the shell's foreground job, else what the page reported (the command a `bb term` pane was
/// opened to run, while it is busy), else the program listening on one of its ports.
pub fn merge(mut entries: Vec<PaneEntry>, facts: &CoreFacts) -> Vec<PaneEntry> {
    for e in &mut entries {
        let Some(pty) = e.pty_id else { continue };
        let listeners = facts
            .listeners
            .get(&pty)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut ports: Vec<u16> = listeners.iter().map(|l| l.port).collect();
        ports.sort_unstable();
        ports.dedup();
        e.ports = ports;
        e.agent = e.agent || facts.agent_ptys.contains(&pty);
        let listener_command = listeners
            .iter()
            .map(|l| {
                if l.command.is_empty() {
                    l.name.clone()
                } else {
                    l.command.clone()
                }
            })
            .find(|c| !c.is_empty());
        e.command = facts
            .jobs
            .get(&pty)
            .cloned()
            .or_else(|| e.command.take().filter(|c| !c.is_empty()))
            .or(listener_command);
    }
    entries
}

/// Every pane with the core's facts merged in. Reads the process table and the OS listener
/// table, so it runs on a thread of the caller's and never on the main one.
pub fn current(app: &AppHandle) -> Vec<PaneEntry> {
    let entries = app.state::<PaneRegistry>().0.lock_or_recover().clone();
    let facts = CoreFacts {
        listeners: ports::listeners_by_pty(app),
        agent_ptys: roster::sessions_get(app.state::<Roster>())
            .into_iter()
            .filter_map(|s| s.pane_id)
            .collect(),
        jobs: app.state::<Ptys>().jobs(),
    };
    merge(entries, &facts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terminal(id: &str, pty: Option<u32>) -> PaneEntry {
        PaneEntry {
            id: id.into(),
            kind: "terminal".into(),
            pty_id: pty,
            ..Default::default()
        }
    }

    fn listener(port: u16, name: &str, command: &str, pty: u32) -> Listener {
        Listener {
            port,
            addresses: vec!["127.0.0.1".into()],
            pid: 100 + u32::from(port),
            started_at: 0,
            name: name.into(),
            command: command.into(),
            cwd: None,
            pty_id: Some(pty),
            from_shell: true,
            system: false,
            own: false,
        }
    }

    #[test]
    fn merges_ports_agents_and_jobs_by_pty() {
        let facts = CoreFacts {
            listeners: HashMap::from([(
                1,
                vec![
                    listener(5173, "node.exe", "node vite", 1),
                    listener(3000, "node.exe", "", 1),
                ],
            )]),
            agent_ptys: HashSet::from([2]),
            jobs: HashMap::from([(1, "pnpm".to_string())]),
        };
        let pad = PaneEntry {
            id: "v1".into(),
            kind: "scratch".into(),
            ..Default::default()
        };
        let out = merge(
            vec![
                terminal("p1", Some(1)),
                terminal("p2", Some(2)),
                pad.clone(),
            ],
            &facts,
        );
        assert_eq!(out[0].ports, vec![3000, 5173]);
        assert_eq!(out[0].command.as_deref(), Some("pnpm"));
        assert!(!out[0].agent);
        assert!(out[1].agent);
        assert!(out[1].ports.is_empty());
        assert_eq!(out[2], pad);
    }

    #[test]
    fn the_page_cannot_clear_an_agent_the_roster_knows() {
        let facts = CoreFacts {
            agent_ptys: HashSet::from([4]),
            ..Default::default()
        };
        let mut page_says = terminal("p4", Some(4));
        page_says.agent = false;
        assert!(merge(vec![page_says], &facts)[0].agent);
        let mut page_only = terminal("p5", Some(5));
        page_only.agent = true;
        assert!(merge(vec![page_only], &facts)[0].agent);
    }

    #[test]
    fn command_falls_back_to_the_page_then_a_listener() {
        let mut launched = terminal("p1", Some(1));
        launched.command = Some("ping -t localhost".into());
        let facts = CoreFacts {
            listeners: HashMap::from([(2, vec![listener(8080, "python.exe", "", 2)])]),
            ..Default::default()
        };
        let out = merge(
            vec![launched, terminal("p2", Some(2)), terminal("p3", Some(3))],
            &facts,
        );
        assert_eq!(out[0].command.as_deref(), Some("ping -t localhost"));
        assert_eq!(out[1].command.as_deref(), Some("python.exe"));
        assert_eq!(out[2].command, None);
    }

    #[test]
    fn a_terminal_without_a_pty_keeps_what_the_page_said() {
        let mut e = terminal("p1", None);
        e.ports = vec![1];
        let facts = CoreFacts {
            agent_ptys: HashSet::from([1]),
            ..Default::default()
        };
        assert_eq!(merge(vec![e.clone()], &facts), vec![e]);
    }
}
