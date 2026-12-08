//! Which saved connection a `bb db query` or `bb db open` argument means (docs/design/database.md
//! section 3.36, "Finding the connection"). Pure: the caller loads the records and scans the repo.
//!
//! An id, then an exact name, then a name ignoring case wins outright. Anything else is read as
//! keywords ("test", "orders staging"), each of which must match the record's tag (with
//! synonyms), name, host, database, SQLite file name, or, for a record the calling folder's repo
//! points at, where the repo names it. Ties go to the records the repo points at, then to the
//! strongest match. No error repeats the argument: an agent may pass a connection string,
//! password and all, where a name belongs.

use std::path::Path;

use super::repo_scan::Candidate;
use super::{ConnectionRecord, Engine, Tag};

/// Words that say nothing about which connection ("the test db"), dropped unless nothing else
/// is left.
const FILLER: &[&str] = &["the", "a", "an", "in", "on", "of", "db", "database", "connection", "conn"];

/// The most matches an ambiguity error lists.
const MAX_LISTED: usize = 8;

/// A repo's connection string, reduced to what matching needs: where it points, and what the
/// repo calls it.
#[derive(Debug, Clone, PartialEq)]
pub struct RepoEntry {
    pub engine: Engine,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub database: Option<String>,
    pub user: Option<String>,
    pub path: Option<String>,
    pub tag: Tag,
    /// The file it came from, its key, and its project, as one lowercase string to search.
    pub label: String,
}

impl RepoEntry {
    pub fn from_candidate(c: &Candidate) -> Self {
        let r = &c.parsed.record;
        RepoEntry {
            engine: r.engine,
            host: r.host.clone(),
            port: r.port,
            database: r.database.clone(),
            user: r.user.clone(),
            path: r.path.clone(),
            tag: c.tag,
            label: format!("{} {} {}", c.source, c.key, c.project).to_lowercase(),
        }
    }
}

fn default_port(engine: Engine) -> Option<u16> {
    match engine {
        Engine::Postgres => Some(5432),
        Engine::Sqlserver => Some(1433),
        Engine::Mysql => Some(3306),
        Engine::Sqlite => None,
    }
}

fn same_path(a: &str, b: &str) -> bool {
    let norm = |p: &str| {
        let p = p.replace('\\', "/");
        if cfg!(windows) { p.to_lowercase() } else { p }
    };
    norm(a) == norm(b)
}

/// Whether the repo entry points where the record does: the pane's rule for a duplicate
/// (`matchSaved` in `connectionProposalModel.ts`), the same engine and host (ignoring case),
/// port, database, and user, or for SQLite the same file.
fn points_at(e: &RepoEntry, r: &ConnectionRecord) -> bool {
    if e.engine != r.engine {
        return false;
    }
    if r.engine == Engine::Sqlite {
        return matches!((&e.path, &r.path), (Some(a), Some(b)) if same_path(a, b));
    }
    let lower = |s: &Option<String>| s.as_deref().unwrap_or("").to_lowercase();
    let text = |s: &Option<String>| s.as_deref().unwrap_or("").to_string();
    lower(&e.host) == lower(&r.host)
        && e.port.or(default_port(e.engine)) == r.port.or(default_port(r.engine))
        && text(&e.database) == text(&r.database)
        && text(&e.user) == text(&r.user)
}

/// The tag a keyword names, if it names one.
fn tag_word(word: &str) -> Option<Tag> {
    match word {
        "dev" | "development" | "local" | "localhost" => Some(Tag::Dev),
        "test" | "testing" | "qa" | "uat" | "staging" | "stage" | "stg" => Some(Tag::Test),
        "prod" | "production" | "prd" | "live" => Some(Tag::Prod),
        _ => None,
    }
}

fn tag_name(tag: Tag) -> &'static str {
    match tag {
        Tag::Dev => "dev",
        Tag::Test => "test",
        Tag::Prod => "prod",
        Tag::None => "",
    }
}

fn keywords(query: &str) -> Vec<String> {
    let words: Vec<String> = query
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let kept: Vec<String> = words.iter().filter(|w| !FILLER.contains(&w.as_str())).cloned().collect();
    if kept.is_empty() { words } else { kept }
}

/// How strongly one keyword matches a record, 0 for not at all. A tag outranks a name, which
/// outranks a database, which outranks a host or the repo's label for it.
fn word_score(word: &str, r: &ConnectionRecord, repo: &[&RepoEntry]) -> u32 {
    if let Some(tag) = tag_word(word) {
        if r.tag == tag || repo.iter().any(|e| e.tag == tag) {
            return 8;
        }
    }
    let name = r.name.to_lowercase();
    if name.split(|c: char| !c.is_alphanumeric()).any(|part| part == word) {
        return 6;
    }
    if name.contains(word) {
        return 4;
    }
    let has = |s: &Option<String>| s.as_deref().is_some_and(|s| s.to_lowercase().contains(word));
    if has(&r.database) {
        return 3;
    }
    // Only the file name of a SQLite path: its folders hold user and project names that would
    // match nearly anything.
    let file = r.path.as_deref().and_then(|p| Path::new(p).file_name()).map(|f| f.to_string_lossy().to_lowercase());
    if file.is_some_and(|f| f.contains(word)) {
        return 3;
    }
    if has(&r.host) || repo.iter().any(|e| e.label.contains(word)) {
        return 2;
    }
    0
}

/// One line of an ambiguity error.
fn describe(r: &ConnectionRecord, in_repo: bool) -> String {
    let engine = match r.engine {
        Engine::Postgres => "postgres",
        Engine::Sqlserver => "sqlserver",
        Engine::Sqlite => "sqlite",
        Engine::Mysql => "mysql",
    };
    let mut line = format!("{} (id {}, {engine}", r.name, r.id);
    if r.tag != Tag::None {
        line.push_str(&format!(", tag {}", tag_name(r.tag)));
    }
    if let Some(db) = r.database.as_deref().filter(|d| !d.is_empty()) {
        line.push_str(&format!(", database {db}"));
    }
    if in_repo {
        line.push_str(", in this repo");
    }
    line.push(')');
    line
}

fn ambiguous(found: &[(&ConnectionRecord, u32, bool)]) -> String {
    let mut lines: Vec<String> = found.iter().take(MAX_LISTED).map(|(r, _, repo)| format!("  {}", describe(r, *repo))).collect();
    if found.len() > MAX_LISTED {
        lines.push(format!("  and {} more", found.len() - MAX_LISTED));
    }
    format!(
        "{} saved connections match; pass one's name or id:\n{}",
        found.len(),
        lines.join("\n")
    )
}

/// What [`resolve`] reports when nothing matches.
pub struct NoMatch<'a> {
    /// The sentence that says where to look (`bb db list` for query).
    pub hint: &'a str,
}

/// The record `query` names. `eligible` limits the keyword search (agent access, for `bb db
/// query`); an id or name still finds an ineligible record, so the caller can say why it may not
/// use it. `repo` gives the calling folder's repo's connection strings, empty outside a repo; it
/// is called only for a keyword search, since it reads the repo's files.
pub fn resolve(
    records: &[ConnectionRecord],
    query: &str,
    repo: impl FnOnce() -> Vec<RepoEntry>,
    eligible: impl Fn(&ConnectionRecord) -> bool,
    none: NoMatch<'_>,
) -> Result<ConnectionRecord, String> {
    if let Some(r) = records.iter().find(|r| r.id == query) {
        return Ok(r.clone());
    }
    let exact: Vec<&ConnectionRecord> = records.iter().filter(|r| r.name == query).collect();
    match exact.as_slice() {
        [one] => return Ok((*one).clone()),
        [] => {}
        many => {
            let ids: Vec<&str> = many.iter().map(|r| r.id.as_str()).collect();
            return Err(format!(
                "{} saved connections have that name; use one of their ids: {}.",
                many.len(),
                ids.join(", ")
            ));
        }
    }
    let folded: Vec<&ConnectionRecord> =
        records.iter().filter(|r| r.name.eq_ignore_ascii_case(query.trim())).collect();
    if let [one] = folded.as_slice() {
        return Ok((*one).clone());
    }

    let words = keywords(query);
    let repo = if words.is_empty() { Vec::new() } else { repo() };
    let mut found: Vec<(&ConnectionRecord, u32, bool)> = Vec::new();
    if !words.is_empty() {
        for r in records.iter().filter(|r| eligible(r)) {
            let linked: Vec<&RepoEntry> = repo.iter().filter(|e| points_at(e, r)).collect();
            let scores: Vec<u32> = words.iter().map(|w| word_score(w, r, &linked)).collect();
            if scores.iter().all(|s| *s > 0) {
                found.push((r, scores.iter().sum(), !linked.is_empty()));
            }
        }
    }
    if found.is_empty() {
        let unsaved = repo.iter().any(|e| {
            !records.iter().any(|r| points_at(e, r))
                && words.iter().all(|w| {
                    let has = |s: &Option<String>| s.as_deref().is_some_and(|s| s.to_lowercase().contains(w.as_str()));
                    tag_word(w) == Some(e.tag) || e.label.contains(w.as_str()) || has(&e.database) || has(&e.host)
                })
        });
        let mut msg = format!("No saved connection matches that name, id, or keywords. {}", none.hint);
        if unsaved {
            msg.push_str(
                " This repo has a matching connection string that is not saved; `bb db import` \
                 offers it to the user.",
            );
        }
        return Err(msg);
    }
    if found.iter().any(|(_, _, repo)| *repo) {
        found.retain(|(_, _, repo)| *repo);
    }
    let best = found.iter().map(|(_, s, _)| *s).max().unwrap_or(0);
    let top: Vec<_> = found.iter().filter(|(_, s, _)| *s == best).cloned().collect();
    if let [(one, _, _)] = top.as_slice() {
        return Ok((*one).clone());
    }
    found.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)));
    Err(ambiguous(&found))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rec(v: serde_json::Value) -> ConnectionRecord {
        serde_json::from_value(v).unwrap()
    }

    fn records() -> Vec<ConnectionRecord> {
        vec![
            rec(json!({ "id": "c1", "name": "Shop local", "engine": "postgres", "host": "localhost", "database": "shop", "user": "me", "tag": "dev", "agentAccess": true })),
            rec(json!({ "id": "c2", "name": "Shop QA", "engine": "postgres", "host": "qa-db.internal", "database": "shop", "user": "app", "tag": "test" })),
            rec(json!({ "id": "c3", "name": "Billing", "engine": "sqlserver", "host": "sql.internal", "database": "billing_test", "tag": "test", "agentAccess": true })),
            rec(json!({ "id": "c4", "name": "Orders", "engine": "sqlite", "path": "C:/work/orders/app.db" })),
            rec(json!({ "id": "c5", "name": "Shop prod", "engine": "postgres", "host": "db.example.com", "database": "shop", "tag": "prod" })),
        ]
    }

    fn none() -> NoMatch<'static> {
        NoMatch { hint: "See bb db list." }
    }

    fn find(query: &str, repo: &[RepoEntry]) -> Result<String, String> {
        resolve(&records(), query, || repo.to_vec(), |_| true, none()).map(|r| r.id)
    }

    fn shop_qa_in_repo() -> RepoEntry {
        RepoEntry {
            engine: Engine::Postgres,
            host: Some("QA-DB.internal".into()),
            port: Some(5432),
            database: Some("shop".into()),
            user: Some("app".into()),
            path: None,
            tag: Tag::Test,
            label: "api/appsettings.staging.json default api".into(),
        }
    }

    #[test]
    fn resolve_takes_an_id_or_name_first() {
        assert_eq!(find("c4", &[]), Ok("c4".into()));
        assert_eq!(find("Orders", &[]), Ok("c4".into()));
        assert_eq!(find("orders", &[]), Ok("c4".into()));
        assert_eq!(find("SHOP QA", &[]), Ok("c2".into()));
    }

    #[test]
    fn resolve_reads_tags_and_their_synonyms() {
        // Two test connections; the name settles it.
        let e = find("test", &[]).unwrap_err();
        assert!(e.contains("2 saved connections match") && e.contains("Shop QA") && e.contains("Billing"), "{e}");
        assert_eq!(find("test shop", &[]), Ok("c2".into()));
        assert_eq!(find("billing staging", &[]), Ok("c3".into()));
        assert_eq!(find("production", &[]), Ok("c5".into()));
        assert_eq!(find("the dev db", &[]), Ok("c1".into()));
    }

    #[test]
    fn resolve_matches_databases_hosts_and_sqlite_files() {
        assert_eq!(find("billing_test", &[]), Ok("c3".into()));
        assert_eq!(find("app.db", &[]), Ok("c4".into()));
        assert_eq!(find("example.com", &[]), Ok("c5".into()));
        // A folder in a SQLite path is not a match: "work" would otherwise match it.
        assert!(find("work", &[]).is_err());
    }

    #[test]
    fn resolve_prefers_what_the_repo_points_at() {
        let repo = [shop_qa_in_repo()];
        assert_eq!(find("test", &repo), Ok("c2".into()));
        // The repo's label for it is searched too.
        assert_eq!(find("appsettings.staging", &repo), Ok("c2".into()));
        // Every shop connection matches "shop"; the repo's one wins.
        assert_eq!(find("shop", &repo), Ok("c2".into()));
    }

    #[test]
    fn resolve_repo_tag_counts_for_an_untagged_record() {
        let mut recs = records();
        recs[3].tag = Tag::None;
        let repo = [RepoEntry {
            engine: Engine::Sqlite,
            host: None,
            port: None,
            database: None,
            user: None,
            path: Some(r"C:\work\orders\app.db".into()),
            tag: Tag::Dev,
            label: ".env database_url".into(),
        }];
        let got = resolve(&recs, "orders dev", || repo.to_vec(), |_| true, none()).map(|r| r.id);
        assert_eq!(got, Ok("c4".into()));
    }

    #[test]
    fn resolve_keyword_search_skips_ineligible_records() {
        let agent = |r: &ConnectionRecord| r.agent_access;
        let got = resolve(&records(), "test", Vec::new, agent, none()).map(|r| r.id);
        assert_eq!(got, Ok("c3".into()));
        // A name still finds one, so the caller can say agent access is off.
        let got = resolve(&records(), "Shop QA", Vec::new, agent, none()).map(|r| r.id);
        assert_eq!(got, Ok("c2".into()));
    }

    #[test]
    fn resolve_never_echoes_the_argument() {
        let secret = "postgres://me:hunter2@localhost/shop";
        let e = find(secret, &[]).unwrap_err();
        assert!(!e.contains("hunter2"), "{e}");
        assert!(e.contains("See bb db list."), "{e}");
    }

    #[test]
    fn resolve_points_at_an_unsaved_repo_string() {
        let repo = [RepoEntry {
            engine: Engine::Mysql,
            host: Some("mysql.test".into()),
            port: None,
            database: Some("crm".into()),
            user: None,
            path: None,
            tag: Tag::Test,
            label: ".env.test database_url".into(),
        }];
        let e = resolve(&records(), "crm test", || repo.to_vec(), |_| true, none()).unwrap_err();
        assert!(e.contains("bb db import"), "{e}");
    }

    #[test]
    fn resolve_rejects_duplicate_exact_names() {
        let mut recs = records();
        recs[1].name = "Shop local".into();
        let e = resolve(&recs, "Shop local", Vec::new, |_| true, none()).unwrap_err();
        assert!(e.contains("use one of their ids: c1, c2"), "{e}");
    }
}
