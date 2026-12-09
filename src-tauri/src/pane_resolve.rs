//! Which open pane a `bb` argument means ("p3", "api server", "3000", "git"; docs/design/app.md
//! section 3.37). Pure: the caller supplies the page's snapshot of its panes as [`PaneEntry`] values.
//!
//! A pane id, then an exact user-given name, then a name ignoring case wins outright. Anything
//! else is read as keywords, each of which must match the pane's name, title, working folder,
//! running command, listening port, tab, or kind. Ties go to the active tab, then the focused
//! pane, then are listed for the caller to choose from. No error repeats the argument: an agent
//! may pass something sensitive where a name belongs.

use serde::{Deserialize, Serialize};

use crate::keywords::{self, contains_word, is_whole_word};

/// Words that say nothing about which pane ("the api pane"), on top of the common filler the
/// keyword helper drops. "db" and "database" are absent: they name the Database kind here.
const FILLER: &[&str] = &["pane", "panes", "tab"];

/// The most matches an ambiguity error lists.
const MAX_LISTED: usize = 8;

/// One open pane, as the page reports it (`camelCase` on the wire).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PaneEntry {
    /// The workspace's own pane id, which `bb` prints and accepts: `p<n>` for a terminal, `v<n>`
    /// for every other kind.
    pub id: String,
    /// A pane kind id from `paneKinds.ts`: terminal, scratch, files, git, ship, search,
    /// containers, database, ports, or browser.
    pub kind: String,
    /// The name of the tab the pane is in.
    pub tab: String,
    /// The name the user gave the pane, if any.
    pub name: Option<String>,
    /// The title the pane sets for itself (a terminal's window title, a folder name).
    pub title: String,
    pub cwd: Option<String>,
    /// The pty behind a terminal pane.
    pub pty_id: Option<u32>,
    /// The foreground command, which the core fills in from the pty's process tree.
    pub command: Option<String>,
    /// TCP ports listening under this pane.
    pub ports: Vec<u16>,
    /// Whether a coding agent runs in it.
    pub agent: bool,
    pub focused: bool,
    pub collapsed: bool,
    /// A scratch pad with no text in it, free to reuse.
    pub scratch_empty: bool,
    /// Whether the pane's tab is the one on screen.
    pub in_active_tab: bool,
    /// A terminal a `bb` command opened, which agents may read and type into without asking.
    pub opened_by_cli: bool,
    /// The user turned on "Let agents read and type here" for this terminal.
    pub agents_allowed: bool,
}

/// Which panes a lookup may return.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneFilter {
    // No `bb` command takes a pane of any kind yet; `bb term` takes terminals only.
    #[allow(dead_code)]
    Any,
    /// Only panes of this kind id ("terminal", "scratch").
    Kind(&'static str),
}

impl PaneFilter {
    fn allows(&self, e: &PaneEntry) -> bool {
        match self {
            PaneFilter::Any => true,
            PaneFilter::Kind(k) => e.kind == *k,
        }
    }

    /// What to call a match in an error ("pane", "terminal pane", "scratch pad").
    fn noun(&self) -> String {
        match self {
            PaneFilter::Any => "pane".into(),
            PaneFilter::Kind("scratch") => "scratch pad".into(),
            PaneFilter::Kind(k) => format!("{k} pane"),
        }
    }
}

/// What the user calls a kind in a sentence, for "that pane is a git pane".
fn kind_noun(kind: &str) -> String {
    if kind == "scratch" {
        "scratch pad".into()
    } else {
        format!("{kind} pane")
    }
}

/// The words that name a kind, beyond its id.
fn kind_words(kind: &str) -> &'static [&'static str] {
    match kind {
        "terminal" => &["terminal", "terminals", "shell", "term", "bash"],
        "scratch" => &["scratch", "pad", "notes", "note"],
        "files" => &["files", "file", "explorer"],
        "git" => &["git"],
        "ship" => &["ship", "ci", "pr"],
        "search" => &["search"],
        "containers" => &["containers", "container", "docker"],
        "database" => &["database", "db", "sql"],
        "ports" => &["ports", "port"],
        "browser" => &["browser", "web"],
        _ => &[],
    }
}

/// The last folder of a working directory, which is what a person calls it ("api" for
/// `C:\work\api`); the parents hold user and project names that would match nearly anything.
fn last_folder(cwd: &str) -> &str {
    cwd.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
}

/// How strongly one keyword matches a pane, 0 for not at all. A name outranks a port, which
/// outranks the title, which outranks the folder and the command, then the kind and the tab.
fn word_score(word: &str, e: &PaneEntry) -> u32 {
    if let Some(name) = e.name.as_deref() {
        if is_whole_word(name, word) {
            return 10;
        }
        if contains_word(name, word) {
            return 8;
        }
    }
    if let Ok(port) = word.strip_prefix(':').unwrap_or(word).parse::<u16>() {
        if e.ports.contains(&port) {
            return 7;
        }
    }
    if contains_word(&e.title, word) {
        return 6;
    }
    if e.cwd
        .as_deref()
        .is_some_and(|c| contains_word(last_folder(c), word))
    {
        return 4;
    }
    if e.command.as_deref().is_some_and(|c| contains_word(c, word)) {
        return 4;
    }
    if e.kind == word || kind_words(&e.kind).contains(&word) {
        return 3;
    }
    if contains_word(&e.tab, word) {
        return 2;
    }
    0
}

/// What a pane is called in a list: the user's name, else its title, else its folder.
fn label(e: &PaneEntry) -> String {
    let named = e.name.as_deref().filter(|n| !n.is_empty());
    let titled = Some(e.title.as_str()).filter(|t| !t.is_empty());
    let folder = e.cwd.as_deref().map(last_folder).filter(|f| !f.is_empty());
    named
        .or(titled)
        .or(folder)
        .unwrap_or("untitled")
        .to_string()
}

fn ambiguous(found: &[&PaneEntry], noun: &str) -> String {
    let mut lines: Vec<String> = found
        .iter()
        .take(MAX_LISTED)
        .map(|e| format!("  {} {} ({}, tab {})", e.id, label(e), e.kind, e.tab))
        .collect();
    if found.len() > MAX_LISTED {
        lines.push(format!("  and {} more", found.len() - MAX_LISTED));
    }
    format!(
        "{} {noun}s match; pass one's id:\n{}",
        found.len(),
        lines.join("\n")
    )
}

/// The one pane among equal matches, or the error that lists them. The active tab's panes come
/// first, then the focused one.
fn pick(found: Vec<&PaneEntry>, noun: &str) -> Result<PaneEntry, String> {
    let mut found = found;
    if found.iter().any(|e| e.in_active_tab) {
        found.retain(|e| e.in_active_tab);
    }
    if found.iter().any(|e| e.focused) {
        found.retain(|e| e.focused);
    }
    match found.as_slice() {
        [one] => Ok((*one).clone()),
        _ => Err(ambiguous(&found, noun)),
    }
}

/// The pane `query` names among those `filter` allows. An id or exact name that names a pane
/// the filter rules out says so rather than reporting no match.
pub fn resolve(
    entries: &[PaneEntry],
    query: &str,
    filter: PaneFilter,
) -> Result<PaneEntry, String> {
    let noun = filter.noun();
    let query = query.trim();
    if query.is_empty() {
        return Err("Give a pane id, name, or keywords.".into());
    }
    let wrong_kind = |e: &PaneEntry| format!("That is a {}, not a {noun}.", kind_noun(&e.kind));

    if let Some(e) = entries.iter().find(|e| e.id.eq_ignore_ascii_case(query)) {
        return if filter.allows(e) {
            Ok(e.clone())
        } else {
            Err(wrong_kind(e))
        };
    }

    let candidates: Vec<&PaneEntry> = entries.iter().filter(|e| filter.allows(e)).collect();
    let named = |same: fn(&str, &str) -> bool| -> Vec<&PaneEntry> {
        entries
            .iter()
            .filter(|e| e.name.as_deref().is_some_and(|n| same(n, query)))
            .collect()
    };
    for same in [
        (|n: &str, q: &str| n == q) as fn(&str, &str) -> bool,
        |n, q| n.eq_ignore_ascii_case(q),
    ] {
        let hits = named(same);
        let allowed: Vec<&PaneEntry> = hits.iter().copied().filter(|e| filter.allows(e)).collect();
        if !allowed.is_empty() {
            return pick(allowed, &noun);
        }
        if let [one] = hits.as_slice() {
            return Err(wrong_kind(one));
        }
    }

    if candidates.is_empty() {
        return Err(format!("No {noun} is open."));
    }
    let words = keywords::keywords(query, FILLER);
    let mut found: Vec<(&PaneEntry, u32)> = Vec::new();
    for e in &candidates {
        let scores: Vec<u32> = words.iter().map(|w| word_score(w, e)).collect();
        if scores.iter().all(|s| *s > 0) {
            found.push((e, scores.iter().sum()));
        }
    }
    let best = found.iter().map(|(_, s)| *s).max();
    let Some(best) = best else {
        return Err(format!("No {noun} matches that id, name, or keywords."));
    };
    let top: Vec<&PaneEntry> = found
        .iter()
        .filter(|(_, s)| *s == best)
        .map(|(e, _)| *e)
        .collect();
    pick(top, &noun)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(id: &str, kind: &str, tab: &str, title: &str) -> PaneEntry {
        PaneEntry {
            id: id.into(),
            kind: kind.into(),
            tab: tab.into(),
            title: title.into(),
            ..Default::default()
        }
    }

    fn named(mut e: PaneEntry, name: &str) -> PaneEntry {
        e.name = Some(name.into());
        e
    }

    fn panes() -> Vec<PaneEntry> {
        let mut api = named(
            pane("p1", "terminal", "Backend", "npm run dev"),
            "API server",
        );
        api.cwd = Some(r"C:\work\shop-api".into());
        api.command = Some("node".into());
        api.ports = vec![3000];
        api.in_active_tab = true;
        let mut web = pane("p2", "terminal", "Backend", "vite");
        web.cwd = Some("/home/me/shop-web".into());
        web.command = Some("vite".into());
        web.ports = vec![5173];
        web.in_active_tab = true;
        let mut pad = pane("p3", "scratch", "Backend", "Scratch");
        pad.in_active_tab = true;
        pad.scratch_empty = true;
        let mut git = pane("p4", "git", "Docs", "docs");
        git.cwd = Some("C:/work/docs/".into());
        let mut other = pane("p5", "terminal", "Docs", "bash");
        other.cwd = Some("C:/work/docs".into());
        vec![api, web, pad, git, other]
    }

    fn find(query: &str) -> Result<String, String> {
        resolve(&panes(), query, PaneFilter::Any).map(|e| e.id)
    }

    #[test]
    fn takes_an_id_first() {
        assert_eq!(find("p4"), Ok("p4".into()));
        assert_eq!(find("P4"), Ok("p4".into()));
        assert_eq!(find(" p2 "), Ok("p2".into()));
    }

    #[test]
    fn takes_an_exact_name_then_one_ignoring_case() {
        assert_eq!(find("API server"), Ok("p1".into()));
        assert_eq!(find("api SERVER"), Ok("p1".into()));
    }

    #[test]
    fn an_exact_name_beats_keyword_matches() {
        let mut e = panes();
        e[1].name = Some("api".into());
        // "api" matches p1's name as a word too (and its folder), but the exact name wins.
        assert_eq!(
            resolve(&e, "api", PaneFilter::Any).map(|e| e.id),
            Ok("p2".into())
        );
    }

    #[test]
    fn duplicate_names_fall_back_to_the_active_tab() {
        let mut e = panes();
        e[0].name = Some("dev".into());
        e[4].name = Some("dev".into());
        assert_eq!(
            resolve(&e, "dev", PaneFilter::Any).map(|e| e.id),
            Ok("p1".into())
        );
    }

    #[test]
    fn keywords_all_have_to_match() {
        assert_eq!(find("shop api"), Ok("p1".into()));
        assert_eq!(find("shop web"), Ok("p2".into()));
        assert!(find("shop nonsense").is_err());
    }

    #[test]
    fn keywords_read_the_folder_command_and_title() {
        assert_eq!(find("vite"), Ok("p2".into()));
        assert_eq!(find("node"), Ok("p1".into()));
        assert_eq!(find("npm"), Ok("p1".into()));
        // Only the last folder counts: "work" is in every cwd above.
        let e = find("work").unwrap_err();
        assert!(e.contains("No pane matches"), "{e}");
    }

    #[test]
    fn keywords_read_ports_with_or_without_a_colon() {
        assert_eq!(find("3000"), Ok("p1".into()));
        assert_eq!(find(":5173"), Ok("p2".into()));
        assert_eq!(find("the :3000 pane"), Ok("p1".into()));
        assert!(find("4000").is_err());
    }

    #[test]
    fn keywords_read_the_kind() {
        assert_eq!(find("pad"), Ok("p3".into()));
        assert_eq!(find("scratch pad"), Ok("p3".into()));
        assert_eq!(find("git"), Ok("p4".into()));
        let mut e = panes();
        e.push(pane("p6", "database", "Docs", "orders"));
        assert_eq!(
            resolve(&e, "db", PaneFilter::Any).map(|e| e.id),
            Ok("p6".into())
        );
    }

    #[test]
    fn a_name_outscores_other_fields() {
        let mut e = panes();
        e[3].name = Some("vite notes".into());
        // p2 matches "vite" in its title and command, p4 in its name.
        assert_eq!(
            resolve(&e, "vite", PaneFilter::Any).map(|e| e.id),
            Ok("p4".into())
        );
    }

    #[test]
    fn filler_words_are_dropped() {
        assert_eq!(find("the shop-api pane"), Ok("p1".into()));
        // Only filler: kept, and matches nothing.
        assert!(find("the pane").is_err());
    }

    #[test]
    fn ties_prefer_the_active_tab_then_the_focused_pane() {
        // "terminal" is the kind of p1, p2, and p5, which score alike.
        let mut e = panes();
        assert_eq!(
            resolve(&e, "terminal", PaneFilter::Any)
                .unwrap_err()
                .lines()
                .count(),
            3
        );
        // p1 and p2 are in the active tab; neither is focused, so both are listed.
        e[1].focused = true;
        assert_eq!(
            resolve(&e, "terminal", PaneFilter::Any).map(|e| e.id),
            Ok("p2".into())
        );
        // With nothing active, a focused pane still breaks the tie.
        for p in &mut e {
            p.in_active_tab = false;
        }
        assert_eq!(
            resolve(&e, "terminal", PaneFilter::Any).map(|e| e.id),
            Ok("p2".into())
        );
        // The active tab's one wins over a focused pane elsewhere.
        e[4].in_active_tab = true;
        assert_eq!(
            resolve(&e, "terminal", PaneFilter::Any).map(|e| e.id),
            Ok("p5".into())
        );
    }

    #[test]
    fn unresolved_ties_list_ids_and_labels() {
        let e = resolve(&panes(), "terminal", PaneFilter::Any).unwrap_err();
        assert!(e.starts_with("2 panes match"), "{e}");
        assert!(e.contains("p1 API server (terminal, tab Backend)"), "{e}");
        assert!(e.contains("p2 vite (terminal, tab Backend)"), "{e}");
        assert!(!e.contains("p5"), "{e}");
    }

    #[test]
    fn the_list_is_capped() {
        let many: Vec<PaneEntry> = (0..12)
            .map(|i| pane(&format!("p{i}"), "terminal", "T", "build"))
            .collect();
        let e = resolve(&many, "build", PaneFilter::Any).unwrap_err();
        assert!(e.starts_with("12 panes match"), "{e}");
        assert!(e.contains("and 4 more"), "{e}");
        assert_eq!(e.lines().count(), 1 + MAX_LISTED + 1);
    }

    #[test]
    fn the_filter_limits_candidates() {
        let only = |q: &str, k| resolve(&panes(), q, PaneFilter::Kind(k)).map(|e| e.id);
        assert_eq!(only("shop", "terminal").unwrap_err().lines().count(), 3);
        assert_eq!(only("docs", "git"), Ok("p4".into()));
        assert_eq!(only("pad", "scratch"), Ok("p3".into()));
        // The id of a pane of another kind says so.
        assert_eq!(
            only("p4", "terminal"),
            Err("That is a git pane, not a terminal pane.".into())
        );
        assert_eq!(
            only("Scratch", "terminal").unwrap_err(),
            "No terminal pane matches that id, name, or keywords."
        );
    }

    #[test]
    fn a_filter_with_no_panes_of_its_kind_says_so() {
        let e = resolve(&panes(), "anything", PaneFilter::Kind("browser")).unwrap_err();
        assert_eq!(e, "No browser pane is open.");
        let e = resolve(&panes(), "anything", PaneFilter::Kind("scratch")).unwrap_err();
        assert_eq!(e, "No scratch pad matches that id, name, or keywords.");
        let e = resolve(&[], "anything", PaneFilter::Kind("scratch")).unwrap_err();
        assert_eq!(e, "No scratch pad is open.");
    }

    #[test]
    fn a_named_pane_of_another_kind_is_reported_as_such() {
        let mut e = panes();
        e[3].name = Some("Docs repo".into());
        let got = resolve(&e, "docs repo", PaneFilter::Kind("terminal")).unwrap_err();
        assert_eq!(got, "That is a git pane, not a terminal pane.");
    }

    #[test]
    fn an_empty_query_is_an_error() {
        assert!(find("  ").is_err());
        assert!(find("").is_err());
    }

    #[test]
    fn no_error_repeats_the_query() {
        let secret = "postgres://me:hunter2@localhost/shop";
        let mut errors = Vec::new();
        errors.push(find(secret).unwrap_err());
        errors.push(resolve(&panes(), secret, PaneFilter::Kind("terminal")).unwrap_err());
        errors.push(resolve(&[], secret, PaneFilter::Any).unwrap_err());
        errors.push(resolve(&panes(), secret, PaneFilter::Kind("browser")).unwrap_err());
        // Ambiguity, and a filtered-out id or name.
        errors.push(resolve(&panes(), "terminal hunter2", PaneFilter::Any).unwrap_err());
        let mut e = panes();
        e[3].name = Some("hunter2".into());
        errors.push(resolve(&e, "hunter2", PaneFilter::Kind("terminal")).unwrap_err());
        for err in errors {
            assert!(
                !err.contains("hunter2") && !err.contains("postgres"),
                "{err}"
            );
        }
    }

    #[test]
    fn deserializes_a_page_snapshot_in_camel_case() {
        let e: PaneEntry = serde_json::from_value(serde_json::json!({
            "id": "p7", "kind": "terminal", "tab": "A", "title": "bash",
            "ptyId": 4, "scratchEmpty": false, "inActiveTab": true, "ports": [8080]
        }))
        .unwrap();
        assert_eq!(
            (e.pty_id, e.in_active_tab, e.ports.as_slice()),
            (Some(4), true, &[8080][..])
        );
        assert_eq!(e.name, None);
        let back = serde_json::to_value(&e).unwrap();
        assert_eq!(back["inActiveTab"], true);
    }
}
