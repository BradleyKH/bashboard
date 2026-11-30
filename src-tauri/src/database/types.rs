//! The Database pane's wire format and connection record (docs/design/database.md section 3.36).
//! The TS side mirrors these shapes exactly, so a field rename here is a breaking change there.

use serde::{Deserialize, Serialize};

/// One event of a run or a fetch-more, streamed to the page in order.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum RunEvent {
    #[serde(rename_all = "camelCase")]
    ResultStart { result_index: usize, columns: Vec<Column> },
    #[serde(rename_all = "camelCase")]
    Rows { result_index: usize, rows: Vec<Vec<Cell>> },
    /// `row_count` counts every row read from the result so far, across fetch-mores. `more` is set
    /// only while the cursor stays open, so Fetch more can continue it.
    #[serde(rename_all = "camelCase")]
    ResultEnd { result_index: usize, row_count: u64, more: bool },
    Message { text: String },
    /// `offset` counts UTF-16 code units into the submitted script, since that is how the page
    /// (and CodeMirror) indexes a string.
    Error { message: String, code: Option<String>, offset: Option<usize> },
    #[serde(rename_all = "camelCase")]
    Done { elapsed_ms: u64, in_transaction: bool, cancelled: bool },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Column {
    pub name: String,
    /// The engine's type name, or empty when it has none (a SQLite expression column).
    pub type_name: String,
    /// None when the engine does not say.
    pub nullable: Option<bool>,
    pub json: bool,
}

/// One value as the page sees it. Numbers appear only when they fit a double exactly; every
/// other value (big integers, decimals, dates, non-finite reals) is a string.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Cell {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    Cut(CutValue),
}

/// A value too large to send whole: binary as hex of its first 256 bytes, or text over 64 KiB.
/// `full_length` is bytes for binary and characters (Unicode scalar values) for text.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CutValue {
    pub cut: String,
    pub full_length: u64,
    pub binary: bool,
}

/// A cell's whole value for the cell viewer: text as is, binary as hex, null as None.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CellValue {
    pub text: Option<String>,
    pub binary: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub server_version: String,
    pub database: String,
    /// True only when the engine itself refuses writes, which is what the pane's lock shows.
    pub read_only_enforced: bool,
    pub in_transaction: bool,
    /// Whether the engine has a database list to pick from.
    pub databases: bool,
}

/// A value whole, as export reads it: no cut, and integers past 2^53 and decimals as text.
#[derive(Debug, Clone, PartialEq)]
pub enum FullCell {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    Binary(Vec<u8>),
}

/// The columns and kept rows (up to `maxRows`) of one result of the last run.
#[derive(Debug, Clone, PartialEq)]
pub struct ResultSnapshot {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<FullCell>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SchemaKind {
    Database,
    Schema,
    Folder,
    Table,
    View,
    Matview,
    Function,
    Procedure,
    Column,
    Index,
}

/// One node of the schema tree. `path` runs from the root to this node, so passing it back
/// lists the node's children.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaNode {
    pub name: String,
    pub kind: SchemaKind,
    pub path: Vec<String>,
    pub expandable: bool,
    /// A column's type, or an index's columns.
    pub detail: Option<String>,
    pub primary_key: bool,
    pub nullable: Option<bool>,
}

/// A password or token, wiped when dropped. It has no `Debug` so it cannot reach a log by
/// accident.
pub struct Secret(pub(super) String);

impl Secret {
    pub fn new(value: String) -> Self {
        Secret(value)
    }

    /// A copy for an engine that takes ownership. The copy is the engine's to drop.
    pub fn expose(&self) -> String {
        self.0.clone()
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        crate::credential_store::wipe(std::mem::take(&mut self.0));
    }
}

/// What a session authenticates with, when its auth mode takes anything.
pub enum Credential {
    Password(Secret),
    /// An Entra access token from a token command, which SQL Server takes in place of a password.
    AccessToken(Secret),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Postgres,
    Sqlserver,
    Sqlite,
    Mysql,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Auth {
    Password,
    Integrated,
    TokenCommand,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TlsMode {
    Disable,
    Prefer,
    Require,
    Verify,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tls {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<TlsMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_file: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub trust_server_certificate: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tag {
    #[default]
    None,
    Dev,
    Test,
    Prod,
}

/// One entry of `connections.json`. It holds no secrets; a password lives in the credential
/// store or the core's memory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionRecord {
    pub id: String,
    pub name: String,
    pub engine: Engine,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// None means the engine's default port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// SQLite only: the database file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<Auth>,
    /// For `auth: tokenCommand`: the program and its arguments, run without a shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_command: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub save_password: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls: Option<Tls>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_only: bool,
    /// Whether `bb db query` may run SQL on this connection. Off unless the user turned it on.
    #[serde(default, skip_serializing_if = "is_false")]
    pub agent_access: bool,
    #[serde(default, skip_serializing_if = "is_default_tag")]
    pub tag: Tag,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_default_tag(tag: &Tag) -> bool {
    *tag == Tag::None
}

fn is_blank(value: &Option<String>) -> bool {
    value.as_deref().map_or(true, |s| s.trim().is_empty())
}

impl ConnectionRecord {
    /// Checks what a connect needs, so a bad record fails with a reason before any network or
    /// file access.
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("The connection has no id.".into());
        }
        if self.name.trim().is_empty() {
            return Err("The connection has no name.".into());
        }
        match self.engine {
            Engine::Sqlite => {
                if is_blank(&self.path) {
                    return Err("A SQLite connection needs the database file's path.".into());
                }
            }
            Engine::Postgres | Engine::Sqlserver | Engine::Mysql => {
                if is_blank(&self.host) {
                    return Err("The connection needs a host.".into());
                }
                if self.auth == Some(Auth::TokenCommand)
                    && self.token_command.as_ref().map_or(true, |c| c.is_empty())
                {
                    return Err("Token command authentication needs a command.".into());
                }
                if self.auth == Some(Auth::Integrated) && self.engine != Engine::Sqlserver {
                    return Err("Windows authentication applies only to SQL Server.".into());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn events_serialize_to_the_wire_format() {
        let start = RunEvent::ResultStart {
            result_index: 0,
            columns: vec![Column { name: "a".into(), type_name: "INTEGER".into(), nullable: None, json: false }],
        };
        assert_eq!(
            serde_json::to_value(&start).unwrap(),
            json!({ "type": "resultStart", "resultIndex": 0,
                    "columns": [{ "name": "a", "typeName": "INTEGER", "nullable": null, "json": false }] })
        );
        let rows = RunEvent::Rows {
            result_index: 1,
            rows: vec![vec![
                Cell::Null,
                Cell::Bool(true),
                Cell::Number(1.5),
                Cell::Text("x".into()),
                Cell::Cut(CutValue { cut: "00ff".into(), full_length: 300, binary: true }),
            ]],
        };
        assert_eq!(
            serde_json::to_value(&rows).unwrap(),
            json!({ "type": "rows", "resultIndex": 1,
                    "rows": [[null, true, 1.5, "x", { "cut": "00ff", "fullLength": 300, "binary": true }]] })
        );
        assert_eq!(
            serde_json::to_value(RunEvent::ResultEnd { result_index: 0, row_count: 3, more: true }).unwrap(),
            json!({ "type": "resultEnd", "resultIndex": 0, "rowCount": 3, "more": true })
        );
        assert_eq!(
            serde_json::to_value(RunEvent::Error { message: "m".into(), code: None, offset: Some(4) }).unwrap(),
            json!({ "type": "error", "message": "m", "code": null, "offset": 4 })
        );
        assert_eq!(
            serde_json::to_value(RunEvent::Done { elapsed_ms: 5, in_transaction: false, cancelled: true }).unwrap(),
            json!({ "type": "done", "elapsedMs": 5, "inTransaction": false, "cancelled": true })
        );
    }

    #[test]
    fn connection_record_round_trips_and_validates() {
        let record: ConnectionRecord = serde_json::from_value(json!({
            "id": "c1", "name": "Local", "engine": "postgres", "host": "localhost", "port": 5432,
            "auth": "tokenCommand", "tokenCommand": ["az", "account"], "savePassword": true,
            "tls": { "mode": "verify", "caFile": "ca.pem" }, "readOnly": true, "tag": "prod"
        }))
        .unwrap();
        assert_eq!(record.auth, Some(Auth::TokenCommand));
        assert_eq!(record.tag, Tag::Prod);
        assert!(record.validate().is_ok());

        let sqlite: ConnectionRecord =
            serde_json::from_value(json!({ "id": "s", "name": "S", "engine": "sqlite" })).unwrap();
        assert!(sqlite.validate().is_err());
        assert_eq!(serde_json::to_value(&sqlite).unwrap(), json!({ "id": "s", "name": "S", "engine": "sqlite" }));
    }

    #[test]
    fn agent_access_defaults_off_and_is_written_only_when_on() {
        assert!(!record_with(json!({})).agent_access);
        let on = record_with(json!({ "agentAccess": true }));
        assert!(on.agent_access);
        assert_eq!(serde_json::to_value(&on).unwrap()["agentAccess"], json!(true));
        assert!(serde_json::to_value(record_with(json!({ "agentAccess": false }))).unwrap().get("agentAccess").is_none());
    }

    fn record_with(extra: serde_json::Value) -> ConnectionRecord {
        let mut base = json!({ "id": "s", "name": "S", "engine": "sqlite", "path": "a.db" });
        base.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }
}
