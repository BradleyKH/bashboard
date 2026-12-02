//! What a connect authenticates with (docs/design/database.md section 3.36): the credential each
//! auth mode resolves to, and the two errors the page answers with a password prompt.

use std::sync::Arc;

use super::super::{mysql, sqlserver, Auth, ConnectionRecord, Credential, Engine, Secret};

/// The exact error of a connect that needs a password it does not have.
pub const NEEDS_PASSWORD: &str = "bashboard:needs-password";
/// Starts the error of a connect whose password the server rejected, followed by ": " and the
/// server's message.
pub const AUTH_FAILED_PREFIX: &str = "bashboard:auth-failed";

/// Runs a token command. A field of the state so tests need no real program.
pub type TokenRunner = Box<dyn Fn(&[String]) -> Result<Secret, String> + Send + Sync>;

/// The auth mode a record connects with. SQLite takes none whatever the record says, and a
/// server record without one uses a password, as the connection dialog defaults it.
pub fn effective_auth(record: &ConnectionRecord) -> Auth {
    match record.engine {
        Engine::Sqlite => Auth::None,
        _ => record.auth.unwrap_or(Auth::Password),
    }
}

/// Where a session's credential comes from, kept with the session so a reconnect can
/// authenticate again without asking.
#[derive(Clone)]
pub enum AuthSource {
    /// `none` and `integrated`: the engine needs nothing from us.
    Nothing,
    Password(Arc<Secret>),
    /// Run on every open rather than cached, since the tokens it prints expire.
    TokenCommand(Vec<String>),
}

/// Resolves a record's auth: a password from `typed`, else `remembered` (typed earlier this run
/// of the app), else `stored` (the credential store), else `NEEDS_PASSWORD`. Other modes never
/// consult memory or the store.
pub fn resolve(
    record: &ConnectionRecord,
    typed: Option<Secret>,
    remembered: impl FnOnce() -> Option<Arc<Secret>>,
    stored: impl FnOnce(&str) -> Option<String>,
) -> Result<AuthSource, String> {
    match effective_auth(record) {
        Auth::Password => typed
            .map(Arc::new)
            .or_else(remembered)
            .or_else(|| stored(&record.id).map(|p| Arc::new(Secret::new(p))))
            .map(AuthSource::Password)
            .ok_or_else(|| NEEDS_PASSWORD.to_string()),
        Auth::TokenCommand => match &record.token_command {
            Some(argv) if !argv.is_empty() => Ok(AuthSource::TokenCommand(argv.clone())),
            _ => Err("Token command authentication needs a command.".into()),
        },
        Auth::Integrated | Auth::None => Ok(AuthSource::Nothing),
    }
}

impl AuthSource {
    /// The credential for one open, and a copy of its secret for scrubbing the open's error.
    /// A token goes to SQL Server as an access token and to Postgres as the password.
    pub fn credential(
        &self,
        engine: Engine,
        run_token: &TokenRunner,
    ) -> Result<(Option<Credential>, Option<Secret>), String> {
        match self {
            AuthSource::Nothing => Ok((None, None)),
            AuthSource::Password(p) => Ok((
                Some(Credential::Password(Secret::new(p.expose()))),
                Some(Secret::new(p.expose())),
            )),
            AuthSource::TokenCommand(argv) => {
                let token = run_token(argv)?;
                let copy = Secret::new(token.expose());
                let credential = if engine == Engine::Sqlserver {
                    Credential::AccessToken(token)
                } else {
                    Credential::Password(token)
                };
                Ok((Some(credential), Some(copy)))
            }
        }
    }
}

/// Whether a connect error is the server rejecting the login, by the engine's code: Postgres
/// ends its connect errors with the SQLSTATE in parentheses, SQL Server and MySQL with their error
/// number.
pub fn is_auth_failure(engine: Engine, error: &str) -> bool {
    match engine {
        Engine::Postgres => error.ends_with("(28P01)") || error.ends_with("(28000)"),
        Engine::Sqlserver => sqlserver::is_auth_failure(error),
        Engine::Mysql => mysql::is_auth_failure(error),
        Engine::Sqlite => false,
    }
}

/// Removes a secret from an engine's error text, in case a driver echoes its connection string.
pub fn scrub(error: String, secret: Option<&Secret>) -> String {
    match secret {
        Some(secret) if !secret.0.is_empty() && error.contains(&secret.0) => {
            error.replace(&secret.0, "********")
        }
        _ => error,
    }
}

/// Why an open failed. A rejected password is kept apart so a connect can ask for another and a
/// reconnect can say so in plain words.
pub enum OpenError {
    AuthFailed(String),
    Other(String),
}

impl OpenError {
    /// The error `db_connect` and `db_schema` return.
    pub fn for_connect(self) -> String {
        match self {
            OpenError::AuthFailed(message) => format!("{AUTH_FAILED_PREFIX}: {message}"),
            OpenError::Other(message) => message,
        }
    }

    /// The server's message alone.
    pub fn message(self) -> String {
        match self {
            OpenError::AuthFailed(message) | OpenError::Other(message) => message,
        }
    }
}
