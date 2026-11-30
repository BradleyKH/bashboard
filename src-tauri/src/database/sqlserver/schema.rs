//! The SQL Server schema tree (docs/design/database.md section 3.36), from the `sys` catalog
//! views. Paths run database, schema, folder, object, so `[db, schema, "Tables", t]` lists a
//! table's columns and its Indexes folder. A catalog query the server refuses (Azure SQL lacks
//! some views, and does not resolve another database's `db.sys.x`) degrades that level to empty
//! rather than failing the tree.

use tiberius::{Row, ToSql};

use super::super::{SchemaKind, SchemaNode};
use super::Client;
use super::values::type_detail;

pub const TABLES: &str = "Tables";
pub const VIEWS: &str = "Views";
pub const PROCEDURES: &str = "Procedures";
pub const INDEXES: &str = "Indexes";

pub enum SchemaError {
    /// The path names nothing the tree has.
    Missing,
    /// The connection failed, as opposed to the server refusing a query.
    Connection(tiberius::error::Error),
}

impl From<tiberius::error::Error> for SchemaError {
    fn from(error: tiberius::error::Error) -> Self {
        SchemaError::Connection(error)
    }
}

/// The children of the node at `path`. `current` is the session's database, whose catalog is
/// read without a database prefix (the only form Azure SQL Database accepts).
pub async fn children(client: &mut Client, current: &str, path: &[String]) -> Result<Vec<SchemaNode>, SchemaError> {
    match path {
        [] => {
            let rows = rows(client, "SELECT name FROM sys.databases WHERE HAS_DBACCESS(name) = 1 ORDER BY name", &[]).await?;
            Ok(names(&rows).map(|name| node(path, name, SchemaKind::Database, true)).collect())
        }
        [db] => {
            let p = prefix(db, current);
            let sql = format!(
                "SELECT s.name FROM {p}sys.schemas s WHERE EXISTS (SELECT 1 FROM {p}sys.objects o \
                 WHERE o.schema_id = s.schema_id AND o.type IN ('U', 'V', 'P') AND o.is_ms_shipped = 0) \
                 ORDER BY s.name"
            );
            let rows = rows(client, &sql, &[]).await?;
            Ok(names(&rows).map(|name| node(path, name, SchemaKind::Schema, true)).collect())
        }
        [_, _] => Ok([TABLES, VIEWS, PROCEDURES]
            .into_iter()
            .map(|name| node(path, name.to_string(), SchemaKind::Folder, true))
            .collect()),
        [db, schema, folder] => {
            let (view, kind, expandable) = match folder.as_str() {
                TABLES => ("tables", SchemaKind::Table, true),
                VIEWS => ("views", SchemaKind::View, true),
                PROCEDURES => ("procedures", SchemaKind::Procedure, false),
                _ => return Err(SchemaError::Missing),
            };
            let p = prefix(db, current);
            let sql = format!(
                "SELECT o.name FROM {p}sys.{view} o JOIN {p}sys.schemas s ON s.schema_id = o.schema_id \
                 WHERE s.name = @P1 AND o.is_ms_shipped = 0 ORDER BY o.name"
            );
            let rows = rows(client, &sql, &[&schema.as_str()]).await?;
            Ok(names(&rows).map(|name| node(path, name, kind, expandable)).collect())
        }
        [db, schema, folder, object] if folder == TABLES || folder == VIEWS => {
            let mut nodes = columns(client, &prefix(db, current), schema, object, path).await?;
            if folder == TABLES {
                nodes.push(node(path, INDEXES.to_string(), SchemaKind::Folder, true));
            }
            Ok(nodes)
        }
        [db, schema, folder, object, indexes] if folder == TABLES && indexes == INDEXES => {
            index_nodes(client, &prefix(db, current), schema, object, path).await
        }
        _ => Err(SchemaError::Missing),
    }
}

async fn columns(
    client: &mut Client,
    p: &str,
    schema: &str,
    object: &str,
    parent: &[String],
) -> Result<Vec<SchemaNode>, SchemaError> {
    let sql = format!(
        "SELECT c.name, t.name, c.max_length, c.precision, c.scale, c.is_nullable, \
         CAST(CASE WHEN EXISTS (SELECT 1 FROM {p}sys.indexes i JOIN {p}sys.index_columns ic \
           ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
           WHERE i.object_id = c.object_id AND i.is_primary_key = 1 AND ic.column_id = c.column_id) \
         THEN 1 ELSE 0 END AS bit) \
         FROM {p}sys.columns c \
         JOIN {p}sys.objects o ON o.object_id = c.object_id \
         JOIN {p}sys.schemas s ON s.schema_id = o.schema_id \
         JOIN {p}sys.types t ON t.user_type_id = c.user_type_id \
         WHERE s.name = @P1 AND o.name = @P2 ORDER BY c.column_id"
    );
    let rows = rows(client, &sql, &[&schema, &object]).await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let name = row.get::<&str, _>(0)?.to_string();
            let type_name = row.get::<&str, _>(1).unwrap_or_default();
            let detail = type_detail(
                type_name,
                row.get::<i16, _>(2).unwrap_or_default(),
                row.get::<u8, _>(3).unwrap_or_default(),
                row.get::<u8, _>(4).unwrap_or_default(),
            );
            let mut column = node(parent, name, SchemaKind::Column, false);
            column.detail = (!detail.is_empty()).then_some(detail);
            column.nullable = row.get::<bool, _>(5);
            column.primary_key = row.get::<bool, _>(6).unwrap_or(false);
            Some(column)
        })
        .collect())
}

async fn index_nodes(
    client: &mut Client,
    p: &str,
    schema: &str,
    object: &str,
    parent: &[String],
) -> Result<Vec<SchemaNode>, SchemaError> {
    // Key columns in key order; a columnstore index has no key order, so its columns follow by
    // position. Included columns are left out, as they are not part of the key.
    let sql = format!(
        "SELECT i.name, c.name FROM {p}sys.indexes i \
         JOIN {p}sys.objects o ON o.object_id = i.object_id \
         JOIN {p}sys.schemas s ON s.schema_id = o.schema_id \
         JOIN {p}sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
         JOIN {p}sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
         WHERE s.name = @P1 AND o.name = @P2 AND i.name IS NOT NULL AND ic.is_included_column = 0 \
         ORDER BY i.name, CASE WHEN ic.key_ordinal = 0 THEN 1 ELSE 0 END, ic.key_ordinal, ic.index_column_id"
    );
    let rows = rows(client, &sql, &[&schema, &object]).await?;
    let mut nodes: Vec<SchemaNode> = Vec::new();
    for row in &rows {
        let (Some(index), Some(column)) = (row.get::<&str, _>(0), row.get::<&str, _>(1)) else {
            continue;
        };
        match nodes.last_mut() {
            Some(last) if last.name == index => {
                let detail = last.detail.get_or_insert_with(String::new);
                detail.push_str(", ");
                detail.push_str(column);
            }
            _ => {
                let mut node = node(parent, index.to_string(), SchemaKind::Index, false);
                node.detail = Some(column.to_string());
                nodes.push(node);
            }
        }
    }
    Ok(nodes)
}

/// Runs a catalog query. A server error comes back as no rows, so that level shows empty; only
/// a connection failure is an error.
async fn rows(client: &mut Client, sql: &str, params: &[&dyn ToSql]) -> Result<Vec<Row>, tiberius::error::Error> {
    let result = match client.query(sql, params).await {
        Ok(stream) => stream.into_first_result().await,
        Err(e) => Err(e),
    };
    match result {
        Ok(rows) => Ok(rows),
        Err(tiberius::error::Error::Server(_)) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn names(rows: &[Row]) -> impl Iterator<Item = String> + '_ {
    rows.iter().filter_map(|row| row.get::<&str, _>(0).map(str::to_string))
}

/// The three-part prefix for another database's catalog, empty for the session's own.
fn prefix(db: &str, current: &str) -> String {
    if db.eq_ignore_ascii_case(current) { String::new() } else { format!("{}.", bracket(db)) }
}

pub fn bracket(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

fn node(parent: &[String], name: String, kind: SchemaKind, expandable: bool) -> SchemaNode {
    let mut path = parent.to_vec();
    path.push(name.clone());
    SchemaNode { name, kind, path, expandable, detail: None, primary_key: false, nullable: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_bracketed_and_prefixed_only_for_other_databases() {
        assert_eq!(bracket("a]b"), "[a]]b]");
        assert_eq!(prefix("Sales", "sales"), "");
        assert_eq!(prefix("x]y", "master"), "[x]]y].");
    }
}
