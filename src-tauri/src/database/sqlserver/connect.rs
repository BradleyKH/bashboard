//! Connecting to SQL Server (docs/design/database.md section 3.36): the plan a record and its
//! credential make, and the login, with TLS, a named instance through the SQL Browser, and an
//! Azure SQL gateway redirect.

use tiberius::{AuthMethod, Config, EncryptionLevel, SqlBrowser};
use tokio::net::TcpStream;
use tokio_util::compat::TokioAsyncWriteCompatExt;

use super::super::tls;
use super::super::{Auth, ConnectionRecord, Credential, TlsMode};
use super::Client;

/// The server's error number for a rejected login, which ends a failed connect's message as
/// "(error 18456)" so the commands can tell a wrong password from other failures.
const LOGIN_FAILED: u32 = 18456;

/// Whether a connect error is the server rejecting the login (error 18456), as opposed to the
/// network or TLS failing.
pub fn is_auth_failure(error: &str) -> bool {
    error.ends_with(&format!("(error {LOGIN_FAILED})"))
}

/// How the client checks the server's certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust {
    /// Encrypt without checking who the server is.
    All,
    /// Check against one CA certificate file (tiberius reads a single `.pem`, `.crt`, or `.der`).
    Ca(String),
    /// Check against the operating system's roots.
    System,
}

/// What a connect does, worked out from the record before any network access.
pub struct Plan {
    pub host: String,
    pub instance: Option<String>,
    pub port: Option<u16>,
    pub database: Option<String>,
    pub auth: AuthMethod,
    /// `NotSupported` (no TLS) or `Required`; `On` is never used, since tiberius panics when a
    /// server refuses it.
    pub encryption: EncryptionLevel,
    pub trust: Trust,
    /// `prefer`: when the encrypted attempt fails before the server answers the login, try again
    /// without TLS.
    pub fallback: bool,
}

pub fn plan(connection: &ConnectionRecord, credential: Option<&Credential>, database: Option<String>) -> Result<Plan, String> {
    let full_host = connection.host.as_deref().unwrap_or_default().trim();
    let (host, instance) = match full_host.split_once('\\') {
        Some((host, instance)) => (host.trim(), Some(instance.trim().to_string()).filter(|i| !i.is_empty())),
        None => (full_host, None),
    };
    if host.is_empty() {
        return Err("The connection needs a host.".into());
    }
    let user = connection.user.as_deref().unwrap_or_default().trim();
    let auth = match connection.auth.unwrap_or(Auth::Password) {
        Auth::Password => match credential {
            Some(Credential::Password(secret)) => {
                if user.is_empty() {
                    return Err("A SQL Server login needs a user name.".into());
                }
                AuthMethod::sql_server(user, secret.expose())
            }
            _ => return Err("bashboard:needs-password".into()),
        },
        Auth::TokenCommand => match credential {
            Some(Credential::AccessToken(token) | Credential::Password(token)) => AuthMethod::aad_token(token.expose()),
            None => return Err("The token command gave no access token.".into()),
        },
        Auth::Integrated => integrated()?,
        Auth::None => {
            return Err("SQL Server needs a login: use password, Windows, or token command authentication.".into());
        }
    };
    let mode = tls::effective_mode(connection.tls.as_ref(), host);
    let ca_file = connection
        .tls
        .as_ref()
        .and_then(|t| t.ca_file.as_deref())
        .map(str::trim)
        .filter(|f| !f.is_empty());
    let (encryption, trust) = match mode {
        TlsMode::Disable => (EncryptionLevel::NotSupported, Trust::All),
        TlsMode::Prefer | TlsMode::Require => (EncryptionLevel::Required, Trust::All),
        TlsMode::Verify => (EncryptionLevel::Required, ca_file.map_or(Trust::System, |f| Trust::Ca(f.to_string()))),
    };
    Ok(Plan {
        host: host.to_string(),
        // A named instance's port comes from the SQL Browser (UDP 1434), so a record's port,
        // which the dialog fills with the default 1433, would send the Browser query to the
        // wrong place.
        port: if instance.is_some() { None } else { connection.port },
        instance,
        database: database.or_else(|| connection.database.clone()).filter(|d| !d.trim().is_empty()),
        auth,
        encryption,
        trust,
        fallback: mode == TlsMode::Prefer,
    })
}

#[cfg(windows)]
fn integrated() -> Result<AuthMethod, String> {
    Ok(AuthMethod::Integrated)
}

#[cfg(not(windows))]
fn integrated() -> Result<AuthMethod, String> {
    Err("Windows authentication works only on Windows.".into())
}

fn config(plan: &Plan, encryption: EncryptionLevel, redirect: Option<(&str, u16)>) -> Config {
    let mut config = Config::new();
    match redirect {
        Some((host, port)) => {
            config.host(host);
            config.port(port);
        }
        None => {
            config.host(&plan.host);
            if let Some(port) = plan.port {
                config.port(port);
            }
            if let Some(instance) = &plan.instance {
                config.instance_name(instance);
            }
        }
    }
    if let Some(database) = &plan.database {
        config.database(database);
    }
    config.application_name("Bashboard");
    config.authentication(plan.auth.clone());
    config.encryption(encryption);
    match &plan.trust {
        Trust::All => config.trust_cert(),
        Trust::Ca(path) => config.trust_cert_ca(path),
        Trust::System => {}
    }
    config
}

pub async fn connect(plan: &Plan) -> Result<Client, String> {
    let attempt = match connect_with(plan, plan.encryption).await {
        Err(e) if plan.fallback && !matches!(e, tiberius::error::Error::Server(_)) => {
            connect_with(plan, EncryptionLevel::NotSupported).await
        }
        other => other,
    };
    attempt.map_err(|e| match e {
        tiberius::error::Error::Server(e) => format!("{} (error {})", e.message(), e.code()),
        tiberius::error::Error::Io { message, .. } => format!("Could not connect to {}: {message}", plan.host),
        tiberius::error::Error::Tls(message) => format!("The TLS handshake with {} failed: {message}", plan.host),
        other => format!("Could not connect to {}: {other}", plan.host),
    })
}

/// One connect, following one redirect: Azure SQL's gateway can answer a login with the address
/// of the node that serves the database.
async fn connect_with(plan: &Plan, encryption: EncryptionLevel) -> Result<Client, tiberius::error::Error> {
    let mut redirect: Option<(String, u16)> = None;
    for _ in 0..2 {
        let config = config(plan, encryption, redirect.as_ref().map(|(h, p)| (h.as_str(), *p)));
        let tcp = if redirect.is_none() && plan.instance.is_some() {
            TcpStream::connect_named(&config).await?
        } else {
            TcpStream::connect(config.get_addr()).await?
        };
        tcp.set_nodelay(true)?;
        match Client::connect(config, tcp.compat_write()).await {
            Err(tiberius::error::Error::Routing { host, port }) => redirect = Some((host, port)),
            other => return other,
        }
    }
    Err(tiberius::error::Error::Protocol("The server redirected the connection more than once.".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{Secret, Tls};
    use serde_json::json;

    fn record(extra: serde_json::Value) -> ConnectionRecord {
        let mut base = json!({ "id": "c", "name": "C", "engine": "sqlserver", "host": "db.example.com", "user": "sa" });
        base.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }

    fn password() -> Option<Credential> {
        Some(Credential::Password(Secret::new("pw".into())))
    }

    #[test]
    fn password_auth_needs_a_password_and_a_user() {
        let err = plan(&record(json!({})), None, None).err().unwrap();
        assert_eq!(err, "bashboard:needs-password");
        let p = plan(&record(json!({ "port": 1444, "database": "app" })), password().as_ref(), None).unwrap();
        assert_eq!(p.auth, AuthMethod::sql_server("sa", "pw"));
        assert_eq!((p.host.as_str(), p.port, p.database.as_deref()), ("db.example.com", Some(1444), Some("app")));
        let err = plan(&record(json!({ "user": " " })), password().as_ref(), None).err().unwrap();
        assert!(err.contains("user name"), "{err}");
    }

    #[test]
    fn a_database_override_wins_over_the_record() {
        let p = plan(&record(json!({ "database": "app" })), password().as_ref(), Some("other".into())).unwrap();
        assert_eq!(p.database.as_deref(), Some("other"));
    }

    #[test]
    fn a_named_instance_resolves_through_the_browser_and_ignores_the_port() {
        let p = plan(&record(json!({ "host": "srv\\SQLEXPRESS", "port": 1433 })), password().as_ref(), None).unwrap();
        assert_eq!((p.host.as_str(), p.instance.as_deref(), p.port), ("srv", Some("SQLEXPRESS"), None));
    }

    #[test]
    fn token_commands_send_an_access_token() {
        let token = Some(Credential::AccessToken(Secret::new("eyJ0".into())));
        let p = plan(&record(json!({ "auth": "tokenCommand", "tokenCommand": ["az"] })), token.as_ref(), None).unwrap();
        assert_eq!(p.auth, AuthMethod::aad_token("eyJ0"));
    }

    #[test]
    fn integrated_auth_is_windows_only() {
        let p = plan(&record(json!({ "auth": "integrated" })), None, None);
        #[cfg(windows)]
        assert_eq!(p.ok().map(|p| p.auth), Some(AuthMethod::Integrated));
        #[cfg(not(windows))]
        assert!(p.err().unwrap().contains("only on Windows"));
    }

    #[test]
    fn tls_modes_map_to_encryption_and_trust() {
        let tls = |mode: &str, trust: bool, ca: Option<&str>| {
            let mut t = json!({ "mode": mode, "trustServerCertificate": trust });
            if let Some(ca) = ca {
                t["caFile"] = json!(ca);
            }
            let p = plan(&record(json!({ "tls": t })), password().as_ref(), None).unwrap();
            (p.encryption, p.trust, p.fallback)
        };
        assert_eq!(tls("disable", true, None), (EncryptionLevel::NotSupported, Trust::All, false));
        assert_eq!(tls("prefer", false, None), (EncryptionLevel::Required, Trust::All, true));
        assert_eq!(tls("require", false, None), (EncryptionLevel::Required, Trust::All, false));
        assert_eq!(tls("verify", false, None), (EncryptionLevel::Required, Trust::System, false));
        assert_eq!(tls("verify", false, Some("ca.pem")), (EncryptionLevel::Required, Trust::Ca("ca.pem".into()), false));
        // trustServerCertificate turns verify into require.
        assert_eq!(tls("verify", true, Some("ca.pem")), (EncryptionLevel::Required, Trust::All, false));
        // No mode: loopback prefers, anything else verifies.
        let local = plan(&record(json!({ "host": "localhost" })), password().as_ref(), None).unwrap();
        assert!(local.fallback);
        let _ = Tls::default();
    }

    #[test]
    fn auth_failures_are_recognized_by_their_number() {
        assert!(is_auth_failure("Login failed for user 'sa'. (error 18456)"));
        assert!(!is_auth_failure("Could not connect to db: refused"));
    }

    #[test]
    fn no_credential_login_is_refused() {
        let err = plan(&record(json!({ "auth": "none" })), None, None).err().unwrap();
        assert!(err.contains("needs a login"), "{err}");
    }
}
