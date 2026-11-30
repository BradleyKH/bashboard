//! The PostgreSQL schema tree from `pg_catalog`: databases, schemas, the Tables, Views,
//! Materialized views, and Functions folders, then a table's columns and its Indexes folder.

use tokio_postgres::error::SqlState;
use tokio_postgres::types::ToSql;
use tokio_postgres::{Client, Row};

use super::super::{SchemaKind, SchemaNode};
use super::describe_error;

const TABLES: &str = "Tables";
const VIEWS: &str = "Views";
const MATVIEWS: &str = "Materialized views";
const FUNCTIONS: &str = "Functions";
const INDEXES: &str = "Indexes";

/// The children of the node at `path`. A session serves one database, so a path into another
/// is refused; the commands open a metadata session per database.
pub async fn children(
    client: &Client,
    database: &str,
    path: &[String],
) -> Result<Vec<SchemaNode>, String> {
    if let Some(first) = path.first() {
        if first != database {
            return Err(format!(
                "This session is connected to {database}, not {first}."
            ));
        }
    }
    match path {
        [] => {
            let rows = query(
                client,
                "SELECT datname::text FROM pg_catalog.pg_database \
                 WHERE datallowconn AND NOT datistemplate ORDER BY 1",
                &[],
            )
            .await?;
            Ok(names(&rows)
                .into_iter()
                .map(|n| node(path, n, SchemaKind::Database, true))
                .collect())
        }
        [_] => {
            let rows = query(
                client,
                "SELECT nspname::text FROM pg_catalog.pg_namespace \
                 WHERE nspname <> 'pg_toast' AND nspname NOT LIKE 'pg\\_temp\\_%' \
                 AND nspname NOT LIKE 'pg\\_toast\\_temp\\_%' ORDER BY 1",
                &[],
            )
            .await?;
            Ok(names(&rows)
                .into_iter()
                .map(|n| node(path, n, SchemaKind::Schema, true))
                .collect())
        }
        [_, _] => Ok([TABLES, VIEWS, MATVIEWS, FUNCTIONS]
            .into_iter()
            .map(|f| node(path, f.to_string(), SchemaKind::Folder, true))
            .collect()),
        [_, schema, folder] => match folder.as_str() {
            TABLES => relations(client, path, schema, "'r', 'p', 'f'", SchemaKind::Table).await,
            VIEWS => relations(client, path, schema, "'v'", SchemaKind::View).await,
            MATVIEWS => relations(client, path, schema, "'m'", SchemaKind::Matview).await,
            FUNCTIONS => functions(client, path, schema).await,
            _ => Err(missing()),
        },
        [_, schema, folder, object] if matches!(folder.as_str(), TABLES | VIEWS | MATVIEWS) => {
            let mut nodes = columns(client, path, schema, object).await?;
            if folder != VIEWS {
                nodes.push(node(path, INDEXES.to_string(), SchemaKind::Folder, true));
            }
            Ok(nodes)
        }
        [_, schema, folder, object, last] if folder != VIEWS && last == INDEXES => {
            indexes(client, path, schema, object).await
        }
        _ => Err(missing()),
    }
}

fn missing() -> String {
    "That schema item does not exist.".into()
}

fn node(parent: &[String], name: String, kind: SchemaKind, expandable: bool) -> SchemaNode {
    let mut path = parent.to_vec();
    path.push(name.clone());
    SchemaNode {
        name,
        kind,
        path,
        expandable,
        detail: None,
        primary_key: false,
        nullable: None,
    }
}

fn names(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .filter_map(|r| r.try_get::<_, String>(0).ok())
        .collect()
}

/// Runs a catalog query. Catalogs differ across versions and forks (Aurora, Azure, Redshift-like
/// servers), so one missing a column, function, or table empties that level instead of failing
/// the whole tree.
async fn query(
    client: &Client,
    sql: &str,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Vec<Row>, String> {
    match client.query(sql, params).await {
        Ok(rows) => Ok(rows),
        Err(e)
            if matches!(
                e.code(),
                Some(&SqlState::UNDEFINED_COLUMN)
                    | Some(&SqlState::UNDEFINED_FUNCTION)
                    | Some(&SqlState::UNDEFINED_TABLE)
            ) =>
        {
            Ok(Vec::new())
        }
        Err(e) => Err(describe_error(&e)),
    }
}

async fn relations(
    client: &Client,
    parent: &[String],
    schema: &str,
    relkinds: &str,
    kind: SchemaKind,
) -> Result<Vec<SchemaNode>, String> {
    let sql = format!(
        "SELECT c.relname::text FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = $1 AND c.relkind IN ({relkinds}) ORDER BY 1"
    );
    let rows = query(client, &sql, &[&schema]).await?;
    Ok(names(&rows)
        .into_iter()
        .map(|n| node(parent, n, kind, true))
        .collect())
}

async fn functions(
    client: &Client,
    parent: &[String],
    schema: &str,
) -> Result<Vec<SchemaNode>, String> {
    let rows = query(
        client,
        "SELECT p.proname::text, pg_catalog.pg_get_function_identity_arguments(p.oid), p.prokind = 'p' \
         FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
         WHERE n.nspname = $1 AND p.prokind IN ('f', 'p') ORDER BY 1, 2",
        &[&schema],
    )
    .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let name: String = row.try_get(0).ok()?;
            let arguments: Option<String> = row.try_get(1).ok()?;
            let procedure: bool = row.try_get(2).ok()?;
            let kind = if procedure {
                SchemaKind::Procedure
            } else {
                SchemaKind::Function
            };
            let mut n = node(parent, name, kind, false);
            n.detail = Some(format!("({})", arguments.unwrap_or_default()));
            Some(n)
        })
        .collect())
}

async fn columns(
    client: &Client,
    parent: &[String],
    schema: &str,
    object: &str,
) -> Result<Vec<SchemaNode>, String> {
    let rows = query(
        client,
        "SELECT a.attname::text, pg_catalog.format_type(a.atttypid, a.atttypmod), a.attnotnull, \
                coalesce(a.attnum = ANY (i.indkey), false) \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         LEFT JOIN pg_catalog.pg_index i ON i.indrelid = c.oid AND i.indisprimary \
         WHERE n.nspname = $1 AND c.relname = $2 AND a.attnum > 0 AND NOT a.attisdropped \
         ORDER BY a.attnum",
        &[&schema, &object],
    )
    .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let mut column = node(parent, row.try_get(0).ok()?, SchemaKind::Column, false);
            column.detail = row.try_get(1).ok()?;
            column.nullable = Some(!row.try_get::<_, bool>(2).ok()?);
            column.primary_key = row.try_get(3).ok()?;
            Some(column)
        })
        .collect())
}

async fn indexes(
    client: &Client,
    parent: &[String],
    schema: &str,
    object: &str,
) -> Result<Vec<SchemaNode>, String> {
    let rows = query(
        client,
        "SELECT ic.relname::text, \
                array_to_string(ARRAY(SELECT pg_catalog.pg_get_indexdef(i.indexrelid, k, true) \
                                      FROM generate_series(1, i.indnatts) k ORDER BY k), ', ') \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class ic ON ic.oid = i.indexrelid \
         JOIN pg_catalog.pg_class c ON c.oid = i.indrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = $1 AND c.relname = $2 ORDER BY 1",
        &[&schema, &object],
    )
    .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let mut index = node(parent, row.try_get(0).ok()?, SchemaKind::Index, false);
            index.detail = row.try_get(1).ok()?;
            Some(index)
        })
        .collect())
}
