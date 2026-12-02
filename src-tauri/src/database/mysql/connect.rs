//! Connecting to MySQL and MariaDB (docs/design/database.md section 3.36): the options a record
//! and its credential make, TLS, and the login.

use std::sync::OnceLock;
use std::time::Duration;

use mysql_async::prelude::Queryable;
use mysql_async::{Conn, DriverError, IoError, Opts, OptsBuilder, SslOpts};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

use super::super::tls;
use super::super::{Auth, ConnectionRecord, Credential, TlsMode};

const DEFAULT_PORT: u16 = 3306;
const DEFAULT_USER: &str = "root";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// The server's error number for a refused login (`ER_ACCESS_DENIED_ERROR`), which ends a failed
/// connect's message as "(error 1045)" so the commands can tell a wrong password from the rest.
const ACCESS_DENIED: u16 = 1045;

/// Whether a connect error is the server rejecting the login, as opposed to the network or TLS
/// failing.
pub(crate) fn is_auth_failure(error: &str) -> bool {
    error.ends_with(&format!("(error {ACCESS_DENIED})"))
}

/// What a connect does, worked out from the record before any network or file access.
pub(super) struct Plan {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: Option<String>,
    pub database: Option<String>,
    pub mode: TlsMode,
    /// Only for `verify`.
    pub ca_file: Option<String>,
    /// A token command's output goes as `mysql_clear_password`, which must never cross the wire
    /// unencrypted, so a cleartext plan has no plain fallback.
    pub cleartext: bool,
}

impl Plan {
    /// `prefer`: when the server offers no TLS, connect again without it.
    pub fn falls_back(&self) -> bool {
        self.mode == TlsMode::Prefer && !self.cleartext
    }

    fn where_(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

pub(super) fn plan(
    record: &ConnectionRecord,
    credential: Option<&Credential>,
    database: Option<String>,
) -> Result<Plan, String> {
    let raw_host = record.host.as_deref().unwrap_or_default().trim();
    // `[::1]` is the dialog's spelling of an IPv6 address; the resolver wants it bare.
    let host = raw_host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(raw_host);
    if host.is_empty() {
        return Err("The connection needs a host.".into());
    }
    let secret = |c: Option<&Credential>| match c {
        Some(Credential::Password(s) | Credential::AccessToken(s)) => Some(s.expose()),
        None => None,
    };
    let (password, cleartext) = match record.auth.unwrap_or(Auth::Password) {
        Auth::Password => match secret(credential) {
            Some(p) => (Some(p), false),
            None => return Err("bashboard:needs-password".into()),
        },
        Auth::TokenCommand => match secret(credential) {
            Some(t) => (Some(t), true),
            None => return Err("The token command gave no access token.".into()),
        },
        Auth::Integrated => return Err("Windows authentication works only with SQL Server.".into()),
        Auth::None => (None, false),
    };
    let mode = tls::effective_mode(record.tls.as_ref(), host);
    if cleartext && mode == TlsMode::Disable {
        return Err(
            "A token command's password is sent in clear text, so it needs TLS: \
                    set the TLS mode to prefer, require, or verify."
                .into(),
        );
    }
    let ca_file = match mode {
        TlsMode::Verify => non_blank(record.tls.as_ref().and_then(|t| t.ca_file.as_deref())),
        _ => None,
    };
    let user = non_blank(record.user.as_deref()).unwrap_or_else(|| DEFAULT_USER.into());
    Ok(Plan {
        host: host.to_string(),
        port: record.port.unwrap_or(DEFAULT_PORT),
        user,
        password,
        database: non_blank(database.as_deref()).or_else(|| non_blank(record.database.as_deref())),
        mode,
        ca_file,
        cleartext,
    })
}

fn non_blank(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(String::from)
}

/// The driver options for a plan, with `ssl` the TLS to ask for (none for plain).
pub(super) fn builder(plan: &Plan, ssl: Option<SslOpts>) -> OptsBuilder {
    OptsBuilder::default()
        .ip_or_hostname(plan.host.clone())
        .tcp_port(plan.port)
        .user(Some(plan.user.clone()))
        .pass(plan.password.clone())
        .db_name(plan.database.clone())
        // The driver would otherwise switch a loopback connect to the server's Unix socket off
        // Windows, which skips TLS and does not match the record.
        .prefer_socket(false)
        .enable_cleartext_plugin(plan.cleartext)
        .connect_attribute("program_name", "Bashboard")
        .ssl_opts(ssl)
}

/// The TLS a plan asks for first. Reads the OS roots and `caFile` for `verify`.
fn ssl_opts(plan: &Plan) -> Result<Option<SslOpts>, String> {
    Ok(match plan.mode {
        TlsMode::Disable => None,
        TlsMode::Prefer | TlsMode::Require => {
            Some(SslOpts::default().with_danger_accept_invalid_certs(true))
        }
        TlsMode::Verify => {
            let mut roots = native_roots().to_vec();
            if let Some(path) = &plan.ca_file {
                roots.extend(read_ca_file(path)?.into_iter().map(|c| c.to_vec()));
            }
            // The driver adds its bundled Mozilla roots to these. Its `PathOrBuf` is not
            // exported, so the roots go in through `From<Vec<u8>>`.
            Some(SslOpts::default().with_root_certs(roots.into_iter().map(Into::into).collect()))
        }
    })
}

/// The OS store's roots as DER, loaded once. The driver adds each with `RootCertStore::add`,
/// which fails the whole connect on one it cannot parse, and Windows stores hold a few of those,
/// so they are dropped here. A store that cannot be read leaves the bundled roots.
fn native_roots() -> &'static [Vec<u8>] {
    static ROOTS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    ROOTS.get_or_init(|| {
        rustls_native_certs::load_native_certs()
            .certs
            .into_iter()
            .filter(|c| rustls::RootCertStore::empty().add(c.clone()).is_ok())
            .map(|c| c.to_vec())
            .collect()
    })
}

fn read_ca_file(path: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("Could not read the CA file {path}: {e}"))?;
    let certs = CertificateDer::pem_slice_iter(&bytes)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("The CA file {path} is not valid PEM: {e}"))?;
    if certs.is_empty() {
        return Err(format!("The CA file {path} holds no PEM certificate."));
    }
    Ok(certs)
}

/// Which server answered, for `SessionInfo.serverVersion`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ServerFlavor {
    pub mariadb: bool,
    /// "MySQL 8.0.36" or "MariaDB 10.11.6".
    pub server_version: String,
}

/// Reads `VERSION()`. MariaDB says so in its version string, sometimes behind the `5.5.5-`
/// prefix it sends old clients (`5.5.5-10.11.6-MariaDB-1:10.11.6+maria~ubu2204`); MySQL's is the
/// number and an optional suffix (`8.0.36`, `5.7.44-log`).
pub(super) fn flavor(version: &str) -> ServerFlavor {
    let version = version.trim();
    let mariadb = version.to_ascii_lowercase().contains("mariadb");
    let bare = if mariadb {
        version.strip_prefix("5.5.5-").unwrap_or(version)
    } else {
        version
    };
    let number = bare.split('-').next().unwrap_or_default().trim();
    let name = if mariadb { "MariaDB" } else { "MySQL" };
    ServerFlavor {
        mariadb,
        server_version: if number.is_empty() {
            name.to_string()
        } else {
            format!("{name} {number}")
        },
    }
}

/// Opens a connection for `record`. The session keeps `conn.opts()` to cancel through
/// `kill_query`, and reconnects by calling this again, since a token command's output expires.
pub(super) async fn connect(
    record: &ConnectionRecord,
    credential: Option<Credential>,
    database: Option<String>,
) -> Result<(Conn, ServerFlavor), String> {
    let plan = plan(record, credential.as_ref(), database)?;
    drop(credential);
    let ssl = ssl_opts(&plan)?;
    let where_ = plan.where_();
    let mut conn = match open(builder(&plan, ssl).into(), &where_).await {
        Err(Failure::NoTls) if plan.falls_back() => {
            open(builder(&plan, None).into(), &where_).await
        }
        other => other,
    }
    .map_err(|f| match f {
        Failure::NoTls if plan.cleartext => format!(
            "{where_} does not offer TLS, which a token command needs to send its password."
        ),
        Failure::NoTls => {
            format!("{where_} does not offer TLS; set the TLS mode to prefer or disable.")
        }
        Failure::Other(message) => message,
    })?;
    let version: Option<String> = conn
        .query_first("SELECT VERSION()")
        .await
        .map_err(|e| describe(&where_, e))?;
    Ok((conn, flavor(version.as_deref().unwrap_or_default())))
}

/// Stops the statement running on connection `id` by sending `KILL QUERY` through a second
/// connection made with the same options.
pub(super) async fn kill_query(opts: &Opts, id: u32) -> Result<(), String> {
    let where_ = format!("{}:{}", opts.ip_or_hostname(), opts.tcp_port());
    let mut conn = open(opts.clone(), &where_).await.map_err(|f| match f {
        Failure::NoTls => format!("{where_} does not offer TLS."),
        Failure::Other(message) => message,
    })?;
    let result = conn
        .query_drop(format!("KILL QUERY {id}"))
        .await
        .map_err(|e| describe(&where_, e));
    let _ = conn.disconnect().await;
    result
}

enum Failure {
    /// The options asked for TLS and the server offers none.
    NoTls,
    Other(String),
}

async fn open(opts: Opts, where_: &str) -> Result<Conn, Failure> {
    match tokio::time::timeout(CONNECT_TIMEOUT, Conn::new(opts)).await {
        Err(_) => Err(Failure::Other(format!(
            "Could not connect to {where_}: no answer within {} seconds.",
            CONNECT_TIMEOUT.as_secs()
        ))),
        Ok(Err(mysql_async::Error::Driver(DriverError::NoClientSslFlagFromServer))) => {
            Err(Failure::NoTls)
        }
        Ok(Err(e)) => Err(Failure::Other(describe(where_, e))),
        Ok(Ok(conn)) => Ok(conn),
    }
}

/// A driver error as text, a server error ending with its number so `is_auth_failure` can read
/// it.
fn describe(where_: &str, error: mysql_async::Error) -> String {
    match error {
        mysql_async::Error::Server(e) => format!(
            "Could not connect to {where_}: {} (error {})",
            e.message, e.code
        ),
        mysql_async::Error::Io(IoError::Tls(e)) => {
            format!("The TLS handshake with {where_} failed: {e}")
        }
        mysql_async::Error::Io(IoError::Io(e)) => format!("Could not connect to {where_}: {e}"),
        other => format!("Could not connect to {where_}: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Secret;
    use serde_json::json;

    fn record(extra: serde_json::Value) -> ConnectionRecord {
        let mut base =
            json!({ "id": "c", "name": "C", "engine": "mysql", "host": "db.example.com" });
        base.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }

    fn password() -> Option<Credential> {
        Some(Credential::Password(Secret::new("pw".into())))
    }

    fn token() -> Option<Credential> {
        Some(Credential::Password(Secret::new("tok".into())))
    }

    #[test]
    fn port_user_and_database_default() {
        let p = plan(&record(json!({})), password().as_ref(), None).unwrap();
        assert_eq!(
            (p.host.as_str(), p.port, p.user.as_str()),
            ("db.example.com", 3306, "root")
        );
        assert_eq!(
            (p.password.as_deref(), p.database.as_deref()),
            (Some("pw"), None)
        );
        let p = plan(
            &record(json!({ "port": 3307, "user": "app", "database": "shop" })),
            password().as_ref(),
            None,
        )
        .unwrap();
        assert_eq!(
            (p.port, p.user.as_str(), p.database.as_deref()),
            (3307, "app", Some("shop"))
        );
        let p = plan(
            &record(json!({ "database": "shop" })),
            password().as_ref(),
            Some("other".into()),
        )
        .unwrap();
        assert_eq!(p.database.as_deref(), Some("other"));
        let p = plan(
            &record(json!({ "host": "[::1]" })),
            password().as_ref(),
            None,
        )
        .unwrap();
        assert_eq!(p.host, "::1");
    }

    #[test]
    fn credentials_by_auth_mode() {
        assert_eq!(
            plan(&record(json!({})), None, None).err().unwrap(),
            "bashboard:needs-password"
        );
        let p = plan(&record(json!({ "auth": "none" })), None, None).unwrap();
        assert_eq!((p.password, p.cleartext), (None, false));
        let err = plan(&record(json!({ "auth": "integrated" })), None, None)
            .err()
            .unwrap();
        assert_eq!(err, "Windows authentication works only with SQL Server.");
        assert!(plan(&record(json!({ "host": " " })), password().as_ref(), None).is_err());
    }

    #[test]
    fn tls_modes_follow_the_shared_table() {
        let mode = |host: &str, t: serde_json::Value| {
            let p = plan(
                &record(json!({ "host": host, "tls": t })),
                password().as_ref(),
                None,
            )
            .unwrap();
            (p.mode, p.falls_back(), p.ca_file)
        };
        assert_eq!(mode("localhost", json!({})), (TlsMode::Prefer, true, None));
        assert_eq!(
            mode("db.example.com", json!({})),
            (TlsMode::Verify, false, None)
        );
        assert_eq!(
            mode("db.example.com", json!({ "mode": "disable" })),
            (TlsMode::Disable, false, None)
        );
        assert_eq!(
            mode(
                "db.example.com",
                json!({ "mode": "verify", "caFile": "rds.pem" })
            ),
            (TlsMode::Verify, false, Some("rds.pem".into()))
        );
        assert_eq!(
            mode(
                "db.example.com",
                json!({ "mode": "verify", "caFile": "rds.pem", "trustServerCertificate": true })
            ),
            (TlsMode::Require, false, None)
        );
    }

    #[test]
    fn a_token_uses_cleartext_only_over_tls() {
        let tok = |t: serde_json::Value| {
            plan(
                &record(json!({ "auth": "tokenCommand", "tokenCommand": ["aws"], "tls": t })),
                token().as_ref(),
                None,
            )
        };
        let p = tok(json!({ "mode": "require" })).unwrap();
        assert!(p.cleartext);
        // prefer must not fall back to plain for a token.
        let p = tok(json!({ "mode": "prefer" })).unwrap();
        assert!(p.cleartext && !p.falls_back());
        let err = tok(json!({ "mode": "disable" })).err().unwrap();
        assert!(err.contains("needs TLS"), "{err}");
        let err = plan(&record(json!({ "auth": "tokenCommand" })), None, None)
            .err()
            .unwrap();
        assert!(err.contains("no access token"), "{err}");
        assert!(
            !plan(&record(json!({})), password().as_ref(), None)
                .unwrap()
                .cleartext
        );
    }

    #[test]
    fn options_carry_the_plan() {
        let p = plan(&record(json!({ "auth": "tokenCommand", "user": "iam", "database": "shop", "tls": { "mode": "require" } })), token().as_ref(), None).unwrap();
        let ssl = ssl_opts(&p).unwrap().unwrap();
        assert!(ssl.accept_invalid_certs());
        let opts: Opts = builder(&p, Some(ssl)).into();
        assert_eq!(
            (opts.ip_or_hostname(), opts.tcp_port()),
            ("db.example.com", 3306)
        );
        assert_eq!(
            (opts.user(), opts.pass(), opts.db_name()),
            (Some("iam"), Some("tok"), Some("shop"))
        );
        assert!(
            opts.enable_cleartext_plugin() && !opts.prefer_socket() && opts.ssl_opts().is_some()
        );
        let attrs = opts.connect_attributes().unwrap();
        assert_eq!(
            attrs.get("program_name").map(String::as_str),
            Some("Bashboard")
        );
        let plain: Opts = builder(
            &plan(
                &record(json!({ "tls": { "mode": "disable" } })),
                password().as_ref(),
                None,
            )
            .unwrap(),
            None,
        )
        .into();
        assert!(plain.ssl_opts().is_none() && !plain.enable_cleartext_plugin());
    }

    #[test]
    fn verify_reads_the_ca_file() {
        let p = plan(
            &record(json!({ "tls": { "mode": "verify", "caFile": "C:/no/such/ca.pem" } })),
            password().as_ref(),
            None,
        )
        .unwrap();
        let err = ssl_opts(&p).err().unwrap();
        assert!(err.contains("C:/no/such/ca.pem"), "{err}");
        let p = plan(&record(json!({})), password().as_ref(), None).unwrap();
        let ssl = ssl_opts(&p).unwrap().unwrap();
        assert!(!ssl.accept_invalid_certs() && !ssl.disable_built_in_roots());
    }

    #[test]
    fn native_roots_read_as_der_by_the_driver() {
        // The driver tries each root as PEM first and keeps it as DER when no PEM section turns
        // up, so a DER root must not parse as (or fail as) PEM.
        for der in native_roots().iter().take(20) {
            let pem: Vec<_> = CertificateDer::pem_slice_iter(der).collect();
            assert!(pem.is_empty());
        }
    }

    #[test]
    fn flavors_from_version_strings() {
        let f = |v: &str| flavor(v);
        assert_eq!(
            f("8.0.36"),
            ServerFlavor {
                mariadb: false,
                server_version: "MySQL 8.0.36".into()
            }
        );
        assert_eq!(f("8.0.35-0ubuntu0.22.04.1").server_version, "MySQL 8.0.35");
        assert_eq!(
            f("5.7.44-log"),
            ServerFlavor {
                mariadb: false,
                server_version: "MySQL 5.7.44".into()
            }
        );
        let maria = ServerFlavor {
            mariadb: true,
            server_version: "MariaDB 10.11.6".into(),
        };
        assert_eq!(f("10.11.6-MariaDB-1:10.11.6+maria~ubu2204"), maria);
        assert_eq!(f("5.5.5-10.11.6-MariaDB-1:10.11.6+maria~ubu2204"), maria);
        assert_eq!(f("").server_version, "MySQL");
    }

    #[test]
    fn auth_failures_are_recognized_by_their_number() {
        assert!(is_auth_failure(
            "Could not connect to db:3306: Access denied for user 'root'@'10.0.0.2' (using password: YES) (error 1045)"
        ));
        assert!(!is_auth_failure(
            "Could not connect to db:3306: Unknown database 'x' (error 1049)"
        ));
        assert!(!is_auth_failure(
            "Could not connect to db:3306: no answer within 15 seconds."
        ));
    }
}
