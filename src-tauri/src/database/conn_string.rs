//! Connection strings to connection records (docs/design/database.md section 3.36): SqlClient and
//! Npgsql keyword strings and `postgres://` URLs, so a string from a config file or an agent maps
//! to fields the same way every time. Pure, no Tauri.
//!
//! A password found in a string comes back only as a `Secret`. Error messages name keywords and
//! never values, since an unquoted `;` or `/` in a password can shift any value into any slot.

use std::fmt;

use super::tls::is_loopback;
use super::{Auth, ConnectionRecord, Engine, Secret, Tag, Tls, TlsMode};

/// The Azure SQL (Microsoft Entra) token command preset, the same argv as `azure-sql-entra` in
/// src/connectionPresets.ts.
pub const AZURE_SQL_TOKEN_COMMAND: &[&str] = &[
    "az",
    "account",
    "get-access-token",
    "--resource",
    "https://database.windows.net/",
    "--query",
    "accessToken",
    "-o",
    "tsv",
];

pub struct Parsed {
    pub record: ConnectionRecord,
    pub password: Option<Secret>,
    /// Keywords (or URL query parameters) the parser skipped, as written, without their values.
    pub ignored: Vec<String>,
    /// True when the string did not settle the engine and `engine_hint` did.
    pub engine_guessed: bool,
}

impl fmt::Debug for Parsed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Parsed")
            .field("record", &self.record)
            .field("password", &self.password.as_ref().map(|_| "<hidden>"))
            .field("ignored", &self.ignored)
            .field("engine_guessed", &self.engine_guessed)
            .finish()
    }
}

/// Parses a connection string or URL. `engine_hint` decides a keyword string that both drivers
/// could read (`Server=...;Database=...;User Id=...`); keywords only one driver knows win over it.
pub fn parse(input: &str, engine_hint: Option<Engine>) -> Result<Parsed, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("The connection string is empty.".into());
    }
    if let Some((engine, rest)) = url_scheme(input) {
        return parse_url(engine, rest);
    }
    parse_keywords(input, engine_hint)
}

/// Sets a record's tag; `prod` starts the connection read-only.
pub fn apply_tag(record: &mut ConnectionRecord, tag: Tag) {
    record.tag = tag;
    record.read_only = tag == Tag::Prod;
}

/// A fresh connection id in the page's format (`crypto.randomUUID()`, `newConnectionId` in
/// src/connectionsModel.ts): a version 4 UUID.
pub fn new_connection_id() -> String {
    let mut b = [0u8; 16];
    // Without the OS generator the id need only be unique among saved connections, so fall back
    // to the clock rather than fail a parse.
    if getrandom::fill(&mut b).is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        b = nanos.to_le_bytes();
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// A record from separate fields, for `bb db add --host ... | --path ...`: SQLite when `engine` is
/// SQLite (only `path` applies), else a server engine built as a parsed string would be, so the
/// loopback TLS rule, the default auth, name, and id match.
pub fn from_fields(
    engine: Engine,
    host: Option<String>,
    port: Option<u16>,
    database: Option<String>,
    user: Option<String>,
    path: Option<String>,
) -> Result<ConnectionRecord, String> {
    let (host, database, user) = (
        host.and_then(non_empty),
        database.and_then(non_empty),
        user.and_then(non_empty),
    );
    let path = path.and_then(non_empty);
    if engine == Engine::Sqlite {
        if host.is_some() || port.is_some() || database.is_some() || user.is_some() {
            return Err(
                "A SQLite connection takes only a file path, not a host, port, database, or user."
                    .into(),
            );
        }
        let path = path.ok_or("A SQLite connection needs the database file's path.")?;
        // Named after the file, as src/connectionsModel.ts `sqliteConnectionForPath` names it.
        let name = path
            .rsplit(['/', '\\'])
            .find(|s| !s.is_empty())
            .unwrap_or(&path)
            .to_string();
        return Ok(ConnectionRecord {
            id: new_connection_id(),
            name,
            engine,
            host: None,
            port: None,
            database: None,
            user: None,
            path: Some(path),
            auth: Some(Auth::None),
            token_command: None,
            save_password: false,
            tls: Some(Tls {
                mode: Some(TlsMode::Disable),
                ca_file: None,
                trust_server_certificate: false,
            }),
            read_only: false,
            agent_access: false,
            tag: Tag::None,
            color: None,
        });
    }
    if path.is_some() {
        return Err("A file path applies only to SQLite connections.".into());
    }
    if host.is_none() {
        return Err("The connection needs a host.".into());
    }
    let fields = Fields {
        host,
        port,
        database,
        user,
        ..Fields::default()
    };
    Ok(build(engine, fields, Vec::new(), false)?.record)
}

// ---- Shared ------------------------------------------------------------------------------------

#[derive(Default)]
struct Fields {
    host: Option<String>,
    port: Option<u16>,
    database: Option<String>,
    user: Option<String>,
    password: Option<Secret>,
    auth: Option<Auth>,
    token_command: Option<Vec<String>>,
    tls_mode: Option<TlsMode>,
    trust: bool,
    ca_file: Option<String>,
}

fn non_empty(value: String) -> Option<String> {
    if value.trim().is_empty() {
        None
    } else {
        Some(value)
    }
}

fn build(
    engine: Engine,
    f: Fields,
    ignored: Vec<String>,
    engine_guessed: bool,
) -> Result<Parsed, String> {
    let host = f.host.ok_or("The connection string names no server.")?;
    // A SQL Server named instance (`host\instance`) connects to `host`, so that is what the
    // loopback rule looks at, as the engine's own connect does.
    let bare_host = host.split('\\').next().unwrap_or(&host);
    let mode = f.tls_mode.unwrap_or(if is_loopback(bare_host) {
        TlsMode::Prefer
    } else {
        TlsMode::Verify
    });
    let name = f.database.clone().unwrap_or_else(|| host.clone());
    let record = ConnectionRecord {
        id: new_connection_id(),
        name,
        engine,
        host: Some(host),
        port: f.port,
        database: f.database,
        user: f.user,
        path: None,
        auth: Some(f.auth.unwrap_or(Auth::Password)),
        token_command: f.token_command,
        save_password: false,
        tls: Some(Tls {
            mode: Some(mode),
            ca_file: f.ca_file,
            trust_server_certificate: f.trust,
        }),
        read_only: false,
        agent_access: false,
        tag: Tag::None,
        color: None,
    };
    Ok(Parsed {
        record,
        password: f.password,
        ignored,
        engine_guessed,
    })
}

fn parse_port(text: &str, keyword: &str) -> Result<u16, String> {
    match text.trim().parse::<u16>() {
        Ok(p) if p > 0 => Ok(p),
        _ => Err(format!("{keyword} is not a port number.")),
    }
}

fn parse_bool(value: &str, keyword: &str) -> Result<bool, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" => Ok(true),
        "false" | "no" | "0" => Ok(false),
        _ => Err(format!("{keyword} must be true or false.")),
    }
}

/// libpq's and Npgsql's SSL modes (and MySQL's), compared without case, spaces, `-`, or `_`.
fn parse_ssl_mode(value: &str, keyword: &str) -> Result<TlsMode, String> {
    let v: String = value
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '_'))
        .collect::<String>()
        .to_ascii_lowercase();
    match v.as_str() {
        "disable" | "disabled" | "allow" | "none" => Ok(TlsMode::Disable),
        "prefer" | "preferred" => Ok(TlsMode::Prefer),
        "require" | "required" => Ok(TlsMode::Require),
        "verifyca" | "verifyfull" | "verifyidentity" => Ok(TlsMode::Verify),
        _ => Err(format!("{keyword} has a value this parser does not know.")),
    }
}

// ---- URLs --------------------------------------------------------------------------------------

fn url_scheme(input: &str) -> Option<(Engine, &str)> {
    let (scheme, rest) = input.split_once("://")?;
    match scheme.to_ascii_lowercase().as_str() {
        "postgres" | "postgresql" => Some((Engine::Postgres, rest)),
        "mysql" => Some((Engine::Mysql, rest)),
        _ => None,
    }
}

fn percent_decode(text: &str, what: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let (Some(h), Some(l)) = (hex_val(bytes.get(i + 1)), hex_val(bytes.get(i + 2))) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out)
        .map_err(|_| format!("The {what} in the URL is not valid UTF-8 once decoded."))
}

fn hex_val(b: Option<&u8>) -> Option<u8> {
    let b = *b?;
    (b as char).to_digit(16).map(|d| d as u8)
}

fn parse_url(engine: Engine, rest: &str) -> Result<Parsed, String> {
    // The last `@` ends the user info, so a password with a raw `@` still parses.
    let (userinfo, after) = match rest.rfind('@') {
        Some(at) => (Some(&rest[..at]), &rest[at + 1..]),
        None => (None, rest),
    };
    let mut f = Fields::default();
    if let Some(info) = userinfo {
        let (user, password) = match info.split_once(':') {
            Some((u, p)) => (u, Some(p)),
            None => (info, None),
        };
        f.user = non_empty(percent_decode(user, "user")?);
        if let Some(p) = password {
            let p = percent_decode(p, "password")?;
            if !p.is_empty() {
                f.password = Some(Secret::new(p));
            }
        }
    }
    let (hostport, path_query) = match after.find(['/', '?']) {
        Some(i) => (&after[..i], &after[i..]),
        None => (after, ""),
    };
    let (path, query) = match path_query.split_once('?') {
        Some((p, q)) => (p, q),
        None => (path_query, ""),
    };
    let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
        let (h, tail) = v6
            .split_once(']')
            .ok_or("The URL's host has no closing `]`.")?;
        (h, tail.strip_prefix(':'))
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (hostport, None),
        }
    };
    f.host = non_empty(percent_decode(host, "host")?);
    if let Some(p) = port.filter(|p| !p.is_empty()) {
        f.port = Some(parse_port(p, "The URL's port")?);
    }
    if let Some(db) = path.strip_prefix('/') {
        f.database = non_empty(percent_decode(db, "database")?);
    }
    let mut ignored = Vec::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(k, "query")?;
        if key.eq_ignore_ascii_case("sslmode") {
            f.tls_mode = Some(parse_ssl_mode(&percent_decode(v, "query")?, "sslmode")?);
        } else {
            push_ignored(&mut ignored, key.trim());
        }
    }
    build(engine, f, ignored, false)
}

// ---- Keyword strings ---------------------------------------------------------------------------

struct Pair {
    /// As written, trimmed, for messages and the ignored list.
    key: String,
    /// Lower case with whitespace removed, so `SSL Mode`, `sslmode`, and `SslMode` match.
    canon: String,
    value: String,
}

/// Splits on the ADO.NET rules: `;` between pairs, keys without case, values trimmed, and a value
/// quoted with `'` or `"` may hold `;`, with a doubled quote standing for one.
fn split_pairs(input: &str) -> Result<Vec<Pair>, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut pairs = Vec::new();
    let mut i = 0;
    let mut part = 0;
    while i < chars.len() {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == ';') {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        part += 1;
        let key_start = i;
        while i < chars.len() && chars[i] != '=' && chars[i] != ';' {
            i += 1;
        }
        if i >= chars.len() || chars[i] == ';' {
            return Err(format!("Part {part} of the connection string has no `=`."));
        }
        let key: String = chars[key_start..i]
            .iter()
            .collect::<String>()
            .trim()
            .to_string();
        if key.is_empty() {
            return Err(format!(
                "Part {part} of the connection string has no keyword."
            ));
        }
        i += 1;
        while i < chars.len() && chars[i].is_whitespace() && chars[i] != ';' {
            i += 1;
        }
        let value = if i < chars.len() && (chars[i] == '\'' || chars[i] == '"') {
            let quote = chars[i];
            i += 1;
            let mut v = String::new();
            loop {
                if i >= chars.len() {
                    return Err(format!("The value of {key} has no closing quote."));
                }
                if chars[i] == quote {
                    if chars.get(i + 1) == Some(&quote) {
                        v.push(quote);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                v.push(chars[i]);
                i += 1;
            }
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            if i < chars.len() && chars[i] != ';' {
                return Err(format!("Text follows the quoted value of {key}."));
            }
            v
        } else {
            let start = i;
            while i < chars.len() && chars[i] != ';' {
                i += 1;
            }
            chars[start..i]
                .iter()
                .collect::<String>()
                .trim()
                .to_string()
        };
        let canon = key
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_lowercase();
        pairs.push(Pair { key, canon, value });
    }
    if pairs.is_empty() {
        return Err("The connection string has no keywords.".into());
    }
    Ok(pairs)
}

const SHARED: &[&str] = &[
    "server",
    "database",
    "userid",
    "password",
    "trustservercertificate",
];
const SQLCLIENT_ONLY: &[&str] = &[
    "datasource",
    "address",
    "initialcatalog",
    "uid",
    "pwd",
    "integratedsecurity",
    "trusted_connection",
    "encrypt",
    "authentication",
];
const NPGSQL_ONLY: &[&str] = &["host", "port", "username", "sslmode", "rootcertificate"];
const MYSQL_KEYS: &[&str] = &[
    "server",
    "host",
    "datasource",
    "address",
    "port",
    "database",
    "initialcatalog",
    "userid",
    "uid",
    "username",
    "user",
    "password",
    "pwd",
    "sslmode",
];

fn push_ignored(ignored: &mut Vec<String>, key: &str) {
    if !key.is_empty() && !ignored.iter().any(|k| k.eq_ignore_ascii_case(key)) {
        ignored.push(key.to_string());
    }
}

fn engine_name(engine: Engine) -> &'static str {
    match engine {
        Engine::Postgres => "PostgreSQL",
        Engine::Sqlserver => "SQL Server",
        Engine::Sqlite => "SQLite",
        Engine::Mysql => "MySQL",
    }
}

fn parse_keywords(input: &str, engine_hint: Option<Engine>) -> Result<Parsed, String> {
    let pairs = split_pairs(input)?;
    let sqlclient = pairs
        .iter()
        .any(|p| SQLCLIENT_ONLY.contains(&p.canon.as_str()));
    let npgsql = pairs
        .iter()
        .any(|p| NPGSQL_ONLY.contains(&p.canon.as_str()));
    // MySQL's driver shares keywords with both, so only the caller can name it.
    let (engine, guessed) = match (engine_hint, sqlclient, npgsql) {
        (Some(Engine::Mysql), _, _) => (Engine::Mysql, true),
        (_, true, true) => {
            return Err("The connection string mixes SQL Server and PostgreSQL keywords.".into());
        }
        (_, true, false) => (Engine::Sqlserver, false),
        (_, false, true) => (Engine::Postgres, false),
        (Some(hint), false, false) => (hint, true),
        (None, false, false) => {
            return Err(
                "This connection string could be SQL Server, PostgreSQL, or MySQL; pass \
                        --engine postgres, --engine sqlserver, or --engine mysql."
                    .into(),
            );
        }
    };
    match engine {
        Engine::Sqlserver => sqlclient_fields(&pairs, guessed),
        Engine::Postgres => npgsql_fields(&pairs, guessed),
        Engine::Mysql => mysql_fields(&pairs),
        Engine::Sqlite => Err(format!(
            "A connection string cannot describe a {} database.",
            engine_name(engine)
        )),
    }
}

fn set_password(f: &mut Fields, value: &str) {
    f.password = if value.is_empty() {
        None
    } else {
        Some(Secret::new(value.to_string()))
    };
}

fn sqlclient_fields(pairs: &[Pair], guessed: bool) -> Result<Parsed, String> {
    let mut f = Fields::default();
    let mut ignored = Vec::new();
    let mut integrated = false;
    for p in pairs {
        let v = p.value.as_str();
        match p.canon.as_str() {
            "server" | "datasource" | "address" => {
                let mut s = v.trim();
                if s.len() >= 4 && s[..4].eq_ignore_ascii_case("tcp:") {
                    s = s[4..].trim_start();
                }
                // `host,port` or `host\instance,port`; the instance stays in the host.
                match s.rsplit_once(',') {
                    Some((h, port)) => {
                        f.host = non_empty(h.trim().to_string());
                        f.port = Some(parse_port(port, &p.key)?);
                    }
                    None => {
                        f.host = non_empty(s.to_string());
                        f.port = None;
                    }
                }
            }
            "database" | "initialcatalog" => f.database = non_empty(v.to_string()),
            "userid" | "uid" => f.user = non_empty(v.to_string()),
            "password" | "pwd" => set_password(&mut f, v),
            "integratedsecurity" | "trusted_connection" => {
                integrated = v.trim().eq_ignore_ascii_case("sspi") || parse_bool(v, &p.key)?;
            }
            "encrypt" => {
                f.tls_mode = Some(match v.trim().to_ascii_lowercase().as_str() {
                    "true" | "yes" | "mandatory" | "strict" => TlsMode::Verify,
                    // SqlClient's `Encrypt=false` still encrypts when the server insists, without
                    // checking the certificate, which is `prefer`, not `disable`.
                    "false" | "no" | "optional" => TlsMode::Prefer,
                    _ => return Err(format!("{} has a value this parser does not know.", p.key)),
                });
            }
            "trustservercertificate" => f.trust = parse_bool(v, &p.key)?,
            "authentication" => {
                let canon: String = v
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>()
                    .to_lowercase();
                match canon.as_str() {
                    "activedirectorydefault" | "activedirectoryinteractive" => {
                        f.auth = Some(Auth::TokenCommand);
                        f.token_command = Some(
                            AZURE_SQL_TOKEN_COMMAND
                                .iter()
                                .map(|s| s.to_string())
                                .collect(),
                        );
                    }
                    "sqlpassword" => f.auth = Some(Auth::Password),
                    _ => push_ignored(&mut ignored, &p.key),
                }
            }
            _ => push_ignored(&mut ignored, &p.key),
        }
    }
    if integrated && f.auth.is_none() {
        f.auth = Some(Auth::Integrated);
    }
    build(Engine::Sqlserver, f, ignored, guessed)
}

fn npgsql_fields(pairs: &[Pair], guessed: bool) -> Result<Parsed, String> {
    let mut f = Fields::default();
    let mut ignored = Vec::new();
    for p in pairs {
        let v = p.value.as_str();
        let canon = p.canon.as_str();
        if !SHARED.contains(&canon) && !NPGSQL_ONLY.contains(&canon) {
            push_ignored(&mut ignored, &p.key);
            continue;
        }
        match canon {
            "host" | "server" => f.host = non_empty(v.to_string()),
            "port" => f.port = Some(parse_port(v, &p.key)?),
            "database" => f.database = non_empty(v.to_string()),
            "username" | "userid" => f.user = non_empty(v.to_string()),
            "password" => set_password(&mut f, v),
            "sslmode" => f.tls_mode = Some(parse_ssl_mode(v, &p.key)?),
            "trustservercertificate" => f.trust = parse_bool(v, &p.key)?,
            "rootcertificate" => f.ca_file = non_empty(v.to_string()),
            _ => push_ignored(&mut ignored, &p.key),
        }
    }
    build(Engine::Postgres, f, ignored, guessed)
}

fn mysql_fields(pairs: &[Pair]) -> Result<Parsed, String> {
    let mut f = Fields::default();
    let mut ignored = Vec::new();
    for p in pairs {
        let v = p.value.as_str();
        let canon = p.canon.as_str();
        if !MYSQL_KEYS.contains(&canon) {
            push_ignored(&mut ignored, &p.key);
            continue;
        }
        match canon {
            "port" => f.port = Some(parse_port(v, &p.key)?),
            "database" | "initialcatalog" => f.database = non_empty(v.to_string()),
            "userid" | "uid" | "username" | "user" => f.user = non_empty(v.to_string()),
            "password" | "pwd" => set_password(&mut f, v),
            "sslmode" => f.tls_mode = Some(parse_ssl_mode(v, &p.key)?),
            _ => f.host = non_empty(v.to_string()),
        }
    }
    build(Engine::Mysql, f, ignored, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PW: &str = "Sup3r;S3cret'pw";

    fn ok(input: &str, hint: Option<Engine>) -> Parsed {
        match parse(input, hint) {
            Ok(p) => p,
            Err(e) => panic!("{input}: {e}"),
        }
    }

    fn err(input: &str, hint: Option<Engine>) -> String {
        match parse(input, hint) {
            Ok(p) => panic!("{input} parsed: {p:?}"),
            Err(e) => e,
        }
    }

    fn pw(p: &Parsed) -> Option<String> {
        p.password.as_ref().map(|s| s.expose())
    }

    fn mode(p: &Parsed) -> Option<TlsMode> {
        p.record.tls.as_ref().and_then(|t| t.mode)
    }

    #[test]
    fn sqlclient_basic_keywords() {
        let p = ok(
            "Data Source=db.example.com;Initial Catalog=Shop;User Id=app;Password=hunter2",
            None,
        );
        let r = &p.record;
        assert_eq!(r.engine, Engine::Sqlserver);
        assert_eq!(r.host.as_deref(), Some("db.example.com"));
        assert_eq!(r.database.as_deref(), Some("Shop"));
        assert_eq!(r.user.as_deref(), Some("app"));
        assert_eq!(r.name, "Shop");
        assert_eq!(r.auth, Some(Auth::Password));
        assert_eq!(pw(&p).as_deref(), Some("hunter2"));
        assert_eq!(mode(&p), Some(TlsMode::Verify));
        assert!(!p.engine_guessed);
        assert!(p.ignored.is_empty());
        assert_eq!(r.id.len(), 36);
        assert!(r.validate().is_ok());
    }

    #[test]
    fn sqlclient_synonyms_and_case() {
        let p = ok(
            "SERVER=srv;database=d;UID=u;PWD=p;integrated security=false",
            None,
        );
        assert_eq!(p.record.engine, Engine::Sqlserver);
        assert_eq!(p.record.user.as_deref(), Some("u"));
        assert_eq!(pw(&p).as_deref(), Some("p"));
        assert_eq!(p.record.auth, Some(Auth::Password));
    }

    #[test]
    fn sqlclient_address_tcp_and_port() {
        let p = ok(
            "Address=tcp:sql.example.com,1433;Database=d",
            Some(Engine::Sqlserver),
        );
        assert_eq!(p.record.host.as_deref(), Some("sql.example.com"));
        assert_eq!(p.record.port, Some(1433));
        let p = ok("Server=tcp:host,1444;Initial Catalog=x", None);
        assert_eq!(p.record.host.as_deref(), Some("host"));
        assert_eq!(p.record.port, Some(1444));
    }

    #[test]
    fn sqlclient_named_instance_stays_in_host() {
        let p = ok(
            r"Data Source=localhost\SQLEXPRESS;Integrated Security=SSPI",
            None,
        );
        assert_eq!(p.record.host.as_deref(), Some(r"localhost\SQLEXPRESS"));
        assert_eq!(p.record.port, None);
        assert_eq!(p.record.auth, Some(Auth::Integrated));
        assert_eq!(p.record.name, r"localhost\SQLEXPRESS");
        // The loopback rule reads the host before the instance.
        assert_eq!(mode(&p), Some(TlsMode::Prefer));
        let p = ok(r"Data Source=box\INST,1500", None);
        assert_eq!(p.record.host.as_deref(), Some(r"box\INST"));
        assert_eq!(p.record.port, Some(1500));
    }

    #[test]
    fn sqlclient_trusted_connection() {
        let p = ok("Server=s;Database=d;Trusted_Connection=True", None);
        assert_eq!(p.record.engine, Engine::Sqlserver);
        assert_eq!(p.record.auth, Some(Auth::Integrated));
    }

    #[test]
    fn sqlclient_encrypt_and_trust() {
        let p = ok("Data Source=localhost;Encrypt=True", None);
        assert_eq!(mode(&p), Some(TlsMode::Verify));
        let p = ok("Data Source=far.example.com;Encrypt=False", None);
        assert_eq!(mode(&p), Some(TlsMode::Prefer));
        let p = ok(
            "Data Source=far;Encrypt=Strict;TrustServerCertificate=true",
            None,
        );
        assert_eq!(mode(&p), Some(TlsMode::Verify));
        assert!(p.record.tls.as_ref().unwrap().trust_server_certificate);
        assert!(err("Data Source=x;Encrypt=maybe", None).contains("Encrypt"));
    }

    #[test]
    fn sqlclient_entra_authentication() {
        for method in [
            "Active Directory Default",
            "active directory interactive",
            "ActiveDirectoryDefault",
        ] {
            let p = ok(
                &format!("Server=x.database.windows.net;Database=d;Authentication={method}"),
                Some(Engine::Sqlserver),
            );
            assert_eq!(p.record.engine, Engine::Sqlserver);
            assert_eq!(p.record.auth, Some(Auth::TokenCommand));
            let argv = p.record.token_command.clone().unwrap();
            assert_eq!(
                argv,
                AZURE_SQL_TOKEN_COMMAND
                    .iter()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>()
            );
            assert!(p.record.validate().is_ok());
        }
        let p = ok(
            "Server=x;Authentication=Active Directory Service Principal",
            None,
        );
        assert_eq!(p.record.auth, Some(Auth::Password));
        assert_eq!(p.ignored, vec!["Authentication".to_string()]);
    }

    #[test]
    fn npgsql_keywords() {
        let p = ok(
            "Host=pg.example.com;Port=6543;Database=app;Username=svc;Password=pw;SSL Mode=Require;\
             Trust Server Certificate=true;Root Certificate=C:\\certs\\ca.pem",
            None,
        );
        let r = &p.record;
        assert_eq!(r.engine, Engine::Postgres);
        assert_eq!(r.host.as_deref(), Some("pg.example.com"));
        assert_eq!(r.port, Some(6543));
        assert_eq!(r.database.as_deref(), Some("app"));
        assert_eq!(r.user.as_deref(), Some("svc"));
        assert_eq!(pw(&p).as_deref(), Some("pw"));
        let tls = r.tls.as_ref().unwrap();
        assert_eq!(tls.mode, Some(TlsMode::Require));
        assert!(tls.trust_server_certificate);
        assert_eq!(tls.ca_file.as_deref(), Some("C:\\certs\\ca.pem"));
    }

    #[test]
    fn npgsql_ssl_modes() {
        for (v, want) in [
            ("Disable", TlsMode::Disable),
            ("Allow", TlsMode::Disable),
            ("Prefer", TlsMode::Prefer),
            ("Require", TlsMode::Require),
            ("VerifyCA", TlsMode::Verify),
            ("VerifyFull", TlsMode::Verify),
        ] {
            let p = ok(&format!("Server=h;SslMode={v}"), None);
            assert_eq!(p.record.engine, Engine::Postgres);
            assert_eq!(mode(&p), Some(want), "{v}");
        }
        let p = ok("Server=h;User Id=u;Port=5432", None);
        assert_eq!(p.record.user.as_deref(), Some("u"));
        assert!(err("Host=h;SSL Mode=sometimes", None).contains("SSL Mode"));
    }

    #[test]
    fn loopback_rule_when_the_string_is_silent() {
        assert_eq!(mode(&ok("Host=localhost", None)), Some(TlsMode::Prefer));
        assert_eq!(mode(&ok("Host=127.0.0.1", None)), Some(TlsMode::Prefer));
        assert_eq!(mode(&ok("Host=db.internal", None)), Some(TlsMode::Verify));
    }

    #[test]
    fn quoting_rules() {
        let p = ok("Host=h;Password='a;b''c';Database=\"x\"\"y\"", None);
        assert_eq!(pw(&p).as_deref(), Some("a;b'c"));
        assert_eq!(p.record.database.as_deref(), Some("x\"y"));
        let p = ok("  host = h ;  database =  spaced name  ; ;", None);
        assert_eq!(p.record.host.as_deref(), Some("h"));
        assert_eq!(p.record.database.as_deref(), Some("spaced name"));
        let p = ok("Host=h;Password=\"it's\"", None);
        assert_eq!(pw(&p).as_deref(), Some("it's"));
    }

    #[test]
    fn postgres_urls() {
        let p = ok(
            "postgresql://us%40er:p%3Ass%2Fw@db.example.com:5433/my%20db?sslmode=verify-full&application_name=x",
            None,
        );
        let r = &p.record;
        assert_eq!(r.engine, Engine::Postgres);
        assert_eq!(r.user.as_deref(), Some("us@er"));
        assert_eq!(pw(&p).as_deref(), Some("p:ss/w"));
        assert_eq!(r.host.as_deref(), Some("db.example.com"));
        assert_eq!(r.port, Some(5433));
        assert_eq!(r.database.as_deref(), Some("my db"));
        assert_eq!(mode(&p), Some(TlsMode::Verify));
        assert_eq!(p.ignored, vec!["application_name".to_string()]);

        let p = ok("postgres://localhost", None);
        assert_eq!(p.record.host.as_deref(), Some("localhost"));
        assert_eq!(p.record.name, "localhost");
        assert!(p.password.is_none());
        assert_eq!(mode(&p), Some(TlsMode::Prefer));

        let p = ok("POSTGRES://u:raw@pw@[::1]:5432/d", None);
        assert_eq!(pw(&p).as_deref(), Some("raw@pw"));
        assert_eq!(p.record.host.as_deref(), Some("::1"));
        assert_eq!(mode(&p), Some(TlsMode::Prefer));

        let p = ok("postgres://h/d?sslmode=disable", None);
        assert_eq!(mode(&p), Some(TlsMode::Disable));
    }

    #[test]
    fn mysql_parses_to_its_engine() {
        let p = ok("mysql://root:pw@localhost:3306/shop", None);
        assert_eq!(p.record.engine, Engine::Mysql);
        assert_eq!(p.record.port, Some(3306));
        let p = ok(
            "Server=m;Port=3307;Database=d;Uid=u;Pwd=p;SslMode=Required",
            Some(Engine::Mysql),
        );
        assert_eq!(p.record.engine, Engine::Mysql);
        assert_eq!(p.record.port, Some(3307));
        assert_eq!(p.record.user.as_deref(), Some("u"));
        assert_eq!(pw(&p).as_deref(), Some("p"));
        assert_eq!(mode(&p), Some(TlsMode::Require));
    }

    #[test]
    fn ambiguous_strings_need_a_hint() {
        let s = "Server=s;Database=d;User Id=u;Password=p";
        let e = err(s, None);
        assert!(e.contains("--engine"), "{e}");
        let p = ok(s, Some(Engine::Postgres));
        assert_eq!(p.record.engine, Engine::Postgres);
        assert!(p.engine_guessed);
        let p = ok(s, Some(Engine::Sqlserver));
        assert_eq!(p.record.engine, Engine::Sqlserver);
        assert!(p.engine_guessed);
        // A driver-only keyword beats the hint.
        let p = ok("Host=h;Database=d", Some(Engine::Sqlserver));
        assert_eq!(p.record.engine, Engine::Postgres);
        assert!(!p.engine_guessed);
        assert!(err(s, Some(Engine::Sqlite)).contains("SQLite"));
        assert!(err("Host=h;Initial Catalog=d", None).contains("mixes"));
    }

    #[test]
    fn unknown_keywords_are_listed_without_values() {
        let p = ok(
            "Host=h;Pooling=true;Command Timeout=30;pooling=false;Database=d",
            None,
        );
        assert_eq!(
            p.ignored,
            vec!["Pooling".to_string(), "Command Timeout".to_string()]
        );
        let p = ok(
            "Server=s;MultipleActiveResultSets=True;Database=d",
            Some(Engine::Sqlserver),
        );
        assert_eq!(p.ignored, vec!["MultipleActiveResultSets".to_string()]);
    }

    #[test]
    fn malformed_input_fails() {
        assert!(err("", None).contains("empty"));
        assert!(err("just text", None).contains("no `=`"));
        assert!(err("Database=d", Some(Engine::Postgres)).contains("no server"));
        assert!(err("Host=h;Port=abc", None).contains("Port"));
        assert!(err("Server=h,99999;Initial Catalog=x", None).contains("Server"));
        assert!(err("Host=h;Database='open", None).contains("closing quote"));
    }

    #[test]
    fn no_error_or_ignored_list_holds_the_password() {
        let encoded = "Sup3r%3BS3cret'pw";
        let bad = [
            format!("Host=h;Password='{PW}"),
            format!("Host=h;Password=\"{PW}\" trailing"),
            format!("Host=h;Port=x;Password='{}'", PW.replace('\'', "''")),
            format!("Password='{}';Server=s", PW.replace('\'', "''")),
            "Host=h;Password=Sup3r;S3cret'pw".to_string(),
            format!(
                "Data Source=h;Password='{}';Encrypt=weird",
                PW.replace('\'', "''")
            ),
            format!("postgres://u:{encoded}@h:notaport/d"),
            format!("postgres://u:Sup3r/S3cret@h/d"),
            format!("postgres://u:%FF{encoded}@h/d"),
            format!("postgres://u:{encoded}@h/d?sslmode=odd"),
            format!("Password='{}'", PW.replace('\'', "''")),
        ];
        for input in &bad {
            match parse(input, None) {
                Err(e) => {
                    assert!(
                        !e.contains("S3cret") && !e.contains("Sup3r"),
                        "{input} -> {e}"
                    );
                }
                Ok(p) => {
                    for k in &p.ignored {
                        assert!(!k.contains("S3cret"), "{input} ignored {k}");
                    }
                }
            }
        }
        let p = ok(
            &format!("Host=h;Password='{}'", PW.replace('\'', "''")),
            None,
        );
        assert_eq!(pw(&p).as_deref(), Some(PW));
        assert!(!format!("{p:?}").contains("S3cret"));
    }

    #[test]
    fn apply_tag_makes_prod_read_only() {
        let mut r = ok("Host=h", None).record;
        apply_tag(&mut r, Tag::Prod);
        assert!(r.read_only);
        apply_tag(&mut r, Tag::Dev);
        assert!(!r.read_only);
        assert_eq!(r.tag, Tag::Dev);
    }

    #[test]
    fn from_fields_builds_server_and_sqlite_records() {
        let r = from_fields(
            Engine::Postgres,
            Some("localhost".into()),
            Some(5433),
            Some("app".into()),
            Some("me".into()),
            None,
        )
        .unwrap();
        assert_eq!(r.engine, Engine::Postgres);
        assert_eq!((r.host.as_deref(), r.port), (Some("localhost"), Some(5433)));
        assert_eq!((r.database.as_deref(), r.user.as_deref()), (Some("app"), Some("me")));
        assert_eq!(r.name, "app");
        assert_eq!(r.auth, Some(Auth::Password));
        assert_eq!(r.tls.as_ref().and_then(|t| t.mode), Some(TlsMode::Prefer));
        assert_eq!(r.id.len(), 36);
        // A remote host verifies, and without a database the host names it.
        let r = from_fields(Engine::Sqlserver, Some("db.example.com".into()), None, None, None, None)
            .unwrap();
        assert_eq!(r.name, "db.example.com");
        assert_eq!(r.tls.as_ref().and_then(|t| t.mode), Some(TlsMode::Verify));

        let r = from_fields(Engine::Sqlite, None, None, None, None, Some("C:\\data\\app.db".into()))
            .unwrap();
        assert_eq!((r.engine, r.name.as_str()), (Engine::Sqlite, "app.db"));
        assert_eq!(r.path.as_deref(), Some("C:\\data\\app.db"));
        assert_eq!(r.auth, Some(Auth::None));
        assert!(r.validate().is_ok());
    }

    #[test]
    fn from_fields_rejects_mixed_or_missing_fields() {
        let e = from_fields(Engine::Postgres, None, Some(5432), None, None, None).unwrap_err();
        assert!(e.contains("needs a host"), "{e}");
        let e = from_fields(Engine::Postgres, Some(" ".into()), None, None, None, None).unwrap_err();
        assert!(e.contains("needs a host"), "{e}");
        let e = from_fields(Engine::Postgres, Some("h".into()), None, None, None, Some("a.db".into()))
            .unwrap_err();
        assert!(e.contains("only to SQLite"), "{e}");
        let e = from_fields(Engine::Sqlite, Some("h".into()), None, None, None, Some("a.db".into()))
            .unwrap_err();
        assert!(e.contains("only a file path"), "{e}");
        let e = from_fields(Engine::Sqlite, None, None, None, None, None).unwrap_err();
        assert!(e.contains("needs the database file"), "{e}");
    }
}
