//! The repo config scan behind Import from repo and `bb db import` (docs/design/proposals/
//! database-pane.md "Repo config discovery, later"): finds connection strings in appsettings
//! files, .NET user secrets, and `.env` files, and parses each with `conn_string`. Pure
//! filesystem reads, no Tauri.
//!
//! Nothing here logs or formats a value: a password goes from the file into a `Secret` inside
//! `Parsed` and stays there, and a string that fails to parse is dropped without its text.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::conn_string::{self, Parsed};
use super::{Engine, Tag};

/// Deep enough for a monorepo's `src/<area>/<project>/` layout and little more.
const MAX_DEPTH: usize = 8;
/// Entries read from directories in one scan, so a repo with a vendored tree outside the skip
/// list cannot stall the pane.
const MAX_ENTRIES: usize = 50_000;
/// A config file larger than this is not a config file.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const SKIPPED_DIRS: [&str; 4] = ["node_modules", "bin", "obj", ".git"];

/// One connection string found in a repo.
#[derive(Debug)]
pub struct Candidate {
    /// The parsed record, named `<project> <key>`, tagged and (for `prod`) read-only. Its id is
    /// fresh and its password, if the string held one, is still inside.
    pub parsed: Parsed,
    /// The repo-relative path with `/` separators, or `user secrets (<project>)`.
    pub source: String,
    /// The connection string's name in the file (`Default`, `DATABASE_URL`).
    // This and `project` are the parts of the record's name, which is what callers show.
    #[allow(dead_code)]
    pub key: String,
    #[allow(dead_code)]
    pub project: String,
    pub tag: Tag,
}

/// What a project file says about its project.
struct Project {
    name: String,
    engine_hint: Option<Engine>,
    secrets_id: Option<String>,
}

/// Scans `root` for connection strings. `secrets_dir` is the .NET user secrets folder, which
/// defaults to the OS's own location.
pub fn scan(root: &Path, secrets_dir: Option<&Path>) -> Vec<Candidate> {
    let default_dir = default_secrets_dir();
    let secrets_dir = secrets_dir.or(default_dir.as_deref());

    let mut files = Vec::new();
    let mut budget = MAX_ENTRIES;
    walk(root, 0, &mut budget, &mut files);

    let mut projects: HashMap<PathBuf, Project> = HashMap::new();
    for file in files.iter().filter(|f| has_ext(f, "csproj")) {
        let (Some(dir), Some(text)) = (file.parent(), read_text(file)) else {
            continue;
        };
        // Several project files in one folder is rare; the first by name speaks for the folder.
        projects
            .entry(dir.to_path_buf())
            .or_insert_with(|| read_project(file, &text));
    }

    let mut out = Vec::new();
    for file in &files {
        let Some(name) = file.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let rel = relative(root, file);
        let owner = owning_project(root, file, &projects);
        let project = owner
            .map(|p| p.name.clone())
            .unwrap_or_else(|| folder_name(root, file));
        let hint = owner.and_then(|p| p.engine_hint);

        if lower == "appsettings.json"
            || (lower.starts_with("appsettings.") && lower.ends_with(".json"))
        {
            let tag = if lower == "appsettings.json" {
                Tag::None
            } else {
                env_tag(&lower["appsettings.".len()..lower.len() - ".json".len()])
            };
            let Some(value) = read_text(file).and_then(|t| lenient_json(&t)) else {
                continue;
            };
            let mut found = Vec::new();
            if let Some(strings) = value.get("ConnectionStrings") {
                collect_strings(strings, "", &mut found);
            }
            push_all(&mut out, found, hint, &rel, &project, tag);
        } else if lower == ".env" || lower.starts_with(".env.") {
            let tag = if lower == ".env" {
                Tag::None
            } else {
                env_tag(&lower[".env.".len()..])
            };
            let Some(text) = read_text(file) else {
                continue;
            };
            push_all(&mut out, env_entries(&text), hint, &rel, &project, tag);
        }
    }

    // User secrets come after the files so a repo's own config lists first.
    if let Some(dir) = secrets_dir {
        let mut owners: Vec<&Project> = projects.values().collect();
        owners.sort_by(|a, b| a.name.cmp(&b.name));
        for project in owners {
            let Some(id) = project.secrets_id.as_deref().filter(|id| is_plain_name(id)) else {
                continue;
            };
            let Some(value) =
                read_text(&dir.join(id).join("secrets.json")).and_then(|t| lenient_json(&t))
            else {
                continue;
            };
            let mut found = Vec::new();
            if let Some(map) = value.as_object() {
                for (key, v) in map {
                    if let Some(rest) = strip_prefix_ci(key, "ConnectionStrings:") {
                        collect_strings(v, rest, &mut found);
                    } else if key.eq_ignore_ascii_case("ConnectionStrings") {
                        collect_strings(v, "", &mut found);
                    }
                }
            }
            let source = format!("user secrets ({})", project.name);
            push_all(
                &mut out,
                found,
                project.engine_hint,
                &source,
                &project.name,
                Tag::Dev,
            );
        }
    }
    out
}

fn push_all(
    out: &mut Vec<Candidate>,
    found: Vec<(String, String)>,
    hint: Option<Engine>,
    source: &str,
    project: &str,
    tag: Tag,
) {
    for (key, text) in found {
        // A string that does not parse (another kind of connection string, a placeholder, an
        // ambiguous keyword string with no hint) has no use in a candidate list.
        let Ok(mut parsed) = conn_string::parse(&text, hint) else {
            continue;
        };
        parsed.record.name = format!("{project} {key}");
        conn_string::apply_tag(&mut parsed.record, tag);
        out.push(Candidate {
            parsed,
            source: source.to_string(),
            key,
            project: project.to_string(),
            tag,
        });
    }
}

/// Collects the files the scan reads, in name order so results are stable. Symlinks are not
/// followed, which also keeps a link back up the tree from looping.
fn walk(dir: &Path, depth: usize, budget: &mut usize, files: &mut Vec<PathBuf>) {
    let Ok(read) = fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = read.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if kind.is_dir() {
            if depth < MAX_DEPTH && !SKIPPED_DIRS.contains(&name.as_str()) {
                walk(&path, depth + 1, budget, files);
            }
        } else if kind.is_file()
            && (name.ends_with(".csproj")
                || name == ".env"
                || name.starts_with(".env.")
                || (name.starts_with("appsettings") && name.ends_with(".json")))
        {
            files.push(path);
        }
    }
}

fn has_ext(path: &Path, ext: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn read_text(path: &Path) -> Option<String> {
    if fs::metadata(path).ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

/// JSON with comments (appsettings files carry them), or None when it still does not parse.
fn lenient_json(text: &str) -> Option<serde_json::Value> {
    let mut stripped = String::new();
    json_comments::StripComments::new(text.as_bytes())
        .read_to_string(&mut stripped)
        .ok()?;
    serde_json::from_str(&stripped).ok()
}

/// Every string under `value`, keyed by its path joined with `:` (the .NET configuration form,
/// so a nested object reads as the flat key it stands for).
fn collect_strings(value: &serde_json::Value, key: &str, out: &mut Vec<(String, String)>) {
    match value {
        serde_json::Value::String(s) if !key.is_empty() => out.push((key.to_string(), s.clone())),
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                let next = if key.is_empty() {
                    k.clone()
                } else {
                    format!("{key}:{k}")
                };
                collect_strings(v, &next, out);
            }
        }
        _ => {}
    }
}

/// `DATABASE_URL` and keys ending `_DATABASE_URL` or `_CONNECTION_STRING`, with their values.
fn env_entries(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let upper = key.to_ascii_uppercase();
        if !(upper == "DATABASE_URL"
            || upper.ends_with("_DATABASE_URL")
            || upper.ends_with("_CONNECTION_STRING"))
        {
            continue;
        }
        let value = env_value(value.trim());
        if !value.is_empty() {
            out.push((key.to_string(), value));
        }
    }
    out
}

/// A `.env` value: quotes removed, or for an unquoted one a trailing ` #` comment cut off.
fn env_value(raw: &str) -> String {
    for quote in ['"', '\''] {
        if let Some(rest) = raw.strip_prefix(quote) {
            return match rest.find(quote) {
                Some(end) => rest[..end].to_string(),
                None => rest.to_string(),
            };
        }
    }
    match raw.find(" #") {
        Some(i) => raw[..i].trim_end().to_string(),
        None => raw.to_string(),
    }
}

/// Maps an environment name from a file name to a tag. `appsettings.Production.json` gives
/// "production"; `.env.production.local` gives "production.local", so any segment may decide.
fn env_tag(name: &str) -> Tag {
    for segment in name.split('.') {
        match segment {
            "development" | "dev" | "local" => return Tag::Dev,
            "test" | "testing" | "staging" | "stage" | "qa" => return Tag::Test,
            "production" | "prod" => return Tag::Prod,
            _ => {}
        }
    }
    Tag::None
}

fn read_project(file: &Path, text: &str) -> Project {
    let lower = text.to_ascii_lowercase();
    let postgres = lower.contains("npgsql");
    let sqlserver = lower.contains("microsoft.data.sqlclient")
        || lower.contains("system.data.sqlclient")
        || lower.contains("microsoft.entityframeworkcore.sqlserver");
    let engine_hint = match (postgres, sqlserver) {
        (true, false) => Some(Engine::Postgres),
        (false, true) => Some(Engine::Sqlserver),
        _ => None,
    };
    let secrets_id = tag_text(text, "UserSecretsId").filter(|id| !id.is_empty());
    let name = file
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    Project {
        name,
        engine_hint,
        secrets_id,
    }
}

/// The text of the first `<name>...</name>` element, trimmed.
fn tag_text(text: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let start = text.find(&open)? + open.len();
    let end = start + text[start..].find(&format!("</{name}>"))?;
    Some(text[start..end].trim().to_string())
}

/// The project whose folder is the nearest at or above `file`, without leaving `root`.
fn owning_project<'a>(
    root: &Path,
    file: &Path,
    projects: &'a HashMap<PathBuf, Project>,
) -> Option<&'a Project> {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if let Some(p) = projects.get(d) {
            return Some(p);
        }
        if d == root {
            break;
        }
        dir = d.parent();
    }
    None
}

/// The name of the folder holding `file`; at the root, the root's own name.
fn folder_name(root: &Path, file: &Path) -> String {
    let dir = file.parent().unwrap_or(root);
    dir.file_name()
        .or_else(|| root.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "repo".to_string())
}

fn relative(root: &Path, file: &Path) -> String {
    let rel = file.strip_prefix(root).unwrap_or(file);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// A `UserSecretsId` becomes a folder name; refuse one that could point elsewhere.
fn is_plain_name(id: &str) -> bool {
    !id.contains(['/', '\\', ':']) && id != "." && id != ".."
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

fn default_secrets_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(|a| PathBuf::from(a).join("Microsoft").join("UserSecrets"))
    } else {
        crate::platform::user_home().map(|h| h.join(".microsoft").join("usersecrets"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str) -> Fixture {
            let dir =
                std::env::temp_dir().join(format!("bb-repo-scan-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Fixture(dir)
        }
        fn write(&self, rel: &str, text: &str) {
            let path = self.0.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fn root(&self) -> PathBuf {
            self.0.join("repo")
        }
        fn no_secrets(&self) -> PathBuf {
            self.0.join("no-secrets")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn find<'a>(found: &'a [Candidate], name: &str) -> &'a Candidate {
        found
            .iter()
            .find(|c| c.parsed.record.name == name)
            .unwrap_or_else(|| {
                panic!(
                    "no candidate named {name}: {:?}",
                    found
                        .iter()
                        .map(|c| &c.parsed.record.name)
                        .collect::<Vec<_>>()
                )
            })
    }

    const PG: &str = "Host=db.example;Database=app;Username=u;Password=hunter2";

    #[test]
    fn appsettings_environments_tags_and_bom() {
        let fx = Fixture::new("appsettings");
        fx.write(
            "repo/Api/Api.csproj",
            r#"<Project><ItemGroup><PackageReference Include="Npgsql" Version="8" /></ItemGroup></Project>"#,
        );
        fx.write(
            "repo/Api/appsettings.json",
            &format!(r#"{{"ConnectionStrings":{{"Default":"{PG}"}}}}"#),
        );
        // A BOM and comments, as Visual Studio writes them.
        fx.write(
            "repo/Api/appsettings.Production.json",
            "\u{feff}{\n// prod\n\"ConnectionStrings\":{/* c */\"Default\":\"Host=prod.example;Database=app;Username=u\"}}",
        );
        fx.write(
            "repo/Api/appsettings.Development.json",
            r#"{"ConnectionStrings":{"Local":"Host=localhost;Database=dev;Username=u"}}"#,
        );
        let found = scan(&fx.root(), Some(&fx.no_secrets()));
        assert_eq!(found.len(), 3);

        // The base and Production files share a name; the source tells them apart.
        let base = found
            .iter()
            .find(|c| c.source == "Api/appsettings.json")
            .unwrap();
        assert_eq!(base.parsed.record.name, "Api Default");
        assert_eq!(base.tag, Tag::None);
        assert_eq!(base.parsed.record.engine, Engine::Postgres);
        assert!(base.parsed.password.is_some());
        assert_eq!(base.project, "Api");
        assert_eq!(base.key, "Default");

        let prod = found
            .iter()
            .find(|c| c.source == "Api/appsettings.Production.json")
            .unwrap();
        assert_eq!(prod.tag, Tag::Prod);
        assert!(prod.parsed.record.read_only);
        assert_eq!(prod.parsed.record.tag, Tag::Prod);
        assert_eq!(prod.parsed.record.host.as_deref(), Some("prod.example"));

        assert_eq!(find(&found, "Api Local").tag, Tag::Dev);
    }

    #[test]
    fn tag_mapping() {
        for (name, tag) in [
            ("development", Tag::Dev),
            ("local", Tag::Dev),
            ("test", Tag::Test),
            ("staging", Tag::Test),
            ("qa", Tag::Test),
            ("production", Tag::Prod),
            ("prod", Tag::Prod),
            ("production.local", Tag::Prod),
            ("example", Tag::None),
            ("", Tag::None),
        ] {
            assert_eq!(env_tag(name), tag, "{name}");
        }
    }

    #[test]
    fn user_secrets_flat_and_nested() {
        let fx = Fixture::new("secrets");
        fx.write(
            "repo/Web/Web.csproj",
            r#"<Project><PropertyGroup><UserSecretsId> abc-123 </UserSecretsId></PropertyGroup>
<ItemGroup><PackageReference Include="Microsoft.Data.SqlClient" Version="5" /></ItemGroup></Project>"#,
        );
        fx.write(
            "secrets/abc-123/secrets.json",
            r#"{"ConnectionStrings:Main":"Server=sql.example;Database=app;User Id=sa;Password=pw",
                "ConnectionStrings":{"Other":"Server=other.example;Database=o;Trusted_Connection=True"},
                "Unrelated":"x"}"#,
        );
        let found = scan(&fx.root(), Some(&fx.0.join("secrets")));
        assert_eq!(found.len(), 2);
        let main = find(&found, "Web Main");
        assert_eq!(main.source, "user secrets (Web)");
        assert_eq!(main.tag, Tag::Dev);
        assert_eq!(main.parsed.record.engine, Engine::Sqlserver);
        assert!(main.parsed.password.is_some());
        assert_eq!(
            find(&found, "Web Other").parsed.record.host.as_deref(),
            Some("other.example")
        );
    }

    #[test]
    fn user_secrets_id_cannot_escape_the_folder() {
        let fx = Fixture::new("secrets-escape");
        fx.write(
            "repo/A/A.csproj",
            "<UserSecretsId>../outside</UserSecretsId>",
        );
        fx.write(
            "outside/secrets.json",
            &format!(r#"{{"ConnectionStrings:X":"{PG}"}}"#),
        );
        fx.write("secrets/keep", "");
        assert!(scan(&fx.root(), Some(&fx.0.join("secrets"))).is_empty());
    }

    #[test]
    fn env_files_in_their_variants() {
        let fx = Fixture::new("env");
        fx.write(
            "repo/.env",
            "# comment\nDATABASE_URL=postgres://u:pw@localhost:5432/app\nOTHER=1\nexport READ_DATABASE_URL=\"postgresql://u@replica/app\"\nAPP_CONNECTION_STRING='postgres://u@h/quoted' # note\nEMPTY_DATABASE_URL=\nREDIS_URL=redis://x\n",
        );
        fx.write(
            "repo/.env.production",
            "DATABASE_URL=postgres://u@prod.example/app\n",
        );
        fx.write(
            "repo/.env.test.local",
            "DATABASE_URL=postgres://u@localhost/t\n",
        );
        let found = scan(&fx.root(), Some(&fx.no_secrets()));
        assert_eq!(found.len(), 5);
        // The project at the root is named for the root folder.
        assert_eq!(find(&found, "repo DATABASE_URL").source, ".env");
        assert!(find(&found, "repo DATABASE_URL").parsed.password.is_some());
        assert_eq!(
            find(&found, "repo READ_DATABASE_URL")
                .parsed
                .record
                .host
                .as_deref(),
            Some("replica")
        );
        assert_eq!(
            find(&found, "repo APP_CONNECTION_STRING")
                .parsed
                .record
                .host
                .as_deref(),
            Some("h")
        );
        let prod = found
            .iter()
            .find(|c| c.source == ".env.production")
            .unwrap();
        assert_eq!(prod.tag, Tag::Prod);
        let test = found
            .iter()
            .find(|c| c.source == ".env.test.local")
            .unwrap();
        assert_eq!(test.tag, Tag::Test);
    }

    #[test]
    fn skipped_folders_and_gitignored_files() {
        let fx = Fixture::new("skip");
        fx.write("repo/.gitignore", ".env\nappsettings.Development.json\n");
        fx.write("repo/.env", "DATABASE_URL=postgres://u@found/app\n");
        fx.write(
            "repo/src/appsettings.Development.json",
            r#"{"ConnectionStrings":{"D":"postgres://u@ignored-file/app"}}"#,
        );
        for dir in [
            "node_modules/pkg",
            "bin/Debug",
            "obj",
            ".git/hooks",
            "BIN/Release",
        ] {
            fx.write(
                &format!("repo/{dir}/.env"),
                "DATABASE_URL=postgres://u@skipped/app\n",
            );
            fx.write(
                &format!("repo/{dir}/appsettings.json"),
                r#"{"ConnectionStrings":{"D":"postgres://u@skipped/app"}}"#,
            );
        }
        let found = scan(&fx.root(), Some(&fx.no_secrets()));
        let mut hosts: Vec<_> = found
            .iter()
            .filter_map(|c| c.parsed.record.host.clone())
            .collect();
        hosts.sort();
        assert_eq!(hosts, ["found", "ignored-file"]);
    }

    #[test]
    fn engine_hints_from_package_references() {
        let fx = Fixture::new("hints");
        let config = r#"{"ConnectionStrings":{"K":"Server=h;Database=d;User Id=u;Password=p"}}"#;
        fx.write(
            "repo/Pg/Pg.csproj",
            r#"<PackageReference Include="Npgsql.EntityFrameworkCore.PostgreSQL" Version="8" />"#,
        );
        fx.write("repo/Pg/appsettings.json", config);
        fx.write(
            "repo/Ms/Ms.csproj",
            r#"<PackageReference Include="Microsoft.EntityFrameworkCore.SqlServer" Version="8" />"#,
        );
        fx.write("repo/Ms/appsettings.json", config);
        fx.write(
            "repo/Old/Old.csproj",
            r#"<PackageReference Include="System.Data.SqlClient" Version="4" />"#,
        );
        fx.write("repo/Old/Sub/appsettings.json", config);
        // No project file: the keyword string is ambiguous and skipped.
        fx.write("repo/Bare/appsettings.json", config);
        let found = scan(&fx.root(), Some(&fx.no_secrets()));
        assert_eq!(found.len(), 3);
        let pg = find(&found, "Pg K");
        assert_eq!(pg.parsed.record.engine, Engine::Postgres);
        assert!(pg.parsed.engine_guessed);
        assert_eq!(find(&found, "Ms K").parsed.record.engine, Engine::Sqlserver);
        // A file below its project's folder still reads that project's packages and name.
        let old = found
            .iter()
            .find(|c| c.source == "Old/Sub/appsettings.json")
            .unwrap();
        assert_eq!(old.parsed.record.engine, Engine::Sqlserver);
        assert_eq!(old.project, "Old");
    }

    #[test]
    fn unparseable_strings_and_files_are_skipped() {
        let fx = Fixture::new("bad");
        fx.write(
            "repo/appsettings.json",
            r#"{"ConnectionStrings":{"Redis":"localhost:6379","Empty":"","Num":5,"Good":"postgres://u@h/d"}}"#,
        );
        fx.write("repo/appsettings.Staging.json", "{ not json");
        fx.write("repo/.env", "DATABASE_URL=not a url at all\n");
        let found = scan(&fx.root(), Some(&fx.no_secrets()));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].key, "Good");
        assert_eq!(found[0].tag, Tag::None);
    }

    #[test]
    fn candidate_debug_hides_the_password() {
        let fx = Fixture::new("debug");
        fx.write("repo/.env", "DATABASE_URL=postgres://u:hunter2@h/d\n");
        let found = scan(&fx.root(), Some(&fx.no_secrets()));
        assert_eq!(found.len(), 1);
        assert!(!format!("{found:?}").contains("hunter2"));
    }

    #[test]
    fn depth_is_capped() {
        let fx = Fixture::new("depth");
        let deep = (0..=MAX_DEPTH + 1)
            .map(|i| format!("d{i}"))
            .collect::<Vec<_>>()
            .join("/");
        fx.write(
            &format!("repo/{deep}/.env"),
            "DATABASE_URL=postgres://u@deep/d\n",
        );
        fx.write("repo/d0/.env", "DATABASE_URL=postgres://u@shallow/d\n");
        let found = scan(&fx.root(), Some(&fx.no_secrets()));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].parsed.record.host.as_deref(), Some("shallow"));
    }
}
