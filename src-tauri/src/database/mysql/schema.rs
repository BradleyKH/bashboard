//! The MySQL schema tree (docs/design/database.md section 3.36), from `information_schema`.
//! A MySQL database is its schema, so paths run database, folder, object: `[db, "Tables", t]`
//! lists a table's columns and its Indexes folder. Every query filters by the names in the path,
//! bound as parameters, so the session's own database does not limit what it can read. A query
//! the server refuses (a restricted login, a catalog a fork lacks) degrades that level to empty
//! rather than failing the tree.

use mysql_async::prelude::Queryable;
use mysql_async::{Conn, Row, Value};

use super::super::{SchemaKind, SchemaNode};

const TABLES: &str = "Tables";
const VIEWS: &str = "Views";
const PROCEDURES: &str = "Procedures";
const FUNCTIONS: &str = "Functions";
const INDEXES: &str = "Indexes";

/// System databases the tree leaves out; compared ignoring case, as `lower_case_table_names`
/// servers report them in either.
const HIDDEN: [&str; 4] = ["information_schema", "performance_schema", "mysql", "sys"];

/// The children of the node at `path`.
pub(super) async fn children(conn: &mut Conn, path: &[String]) -> Result<Vec<SchemaNode>, String> {
    match path {
        [] => {
            let rows = query(
                conn,
                "SELECT SCHEMA_NAME AS name FROM information_schema.SCHEMATA ORDER BY SCHEMA_NAME",
                Vec::new(),
            )
            .await?;
            Ok(database_nodes(path, names(&rows)))
        }
        [_] => Ok(folder_nodes(path)),
        [db, folder] => match folder.as_str() {
            TABLES | VIEWS => {
                let table_type = if folder == TABLES { "BASE TABLE" } else { "VIEW" };
                // MariaDB reports a system-versioned table under its own type.
                let rows = query(
                    conn,
                    "SELECT TABLE_NAME AS name FROM information_schema.TABLES \
                     WHERE TABLE_SCHEMA = ? AND (TABLE_TYPE = ? OR (? = 'BASE TABLE' AND TABLE_TYPE = 'SYSTEM VERSIONED')) \
                     ORDER BY TABLE_NAME",
                    vec![db.as_str().into(), table_type.into(), table_type.into()],
                )
                .await?;
                Ok(object_nodes(path, folder, names(&rows)))
            }
            PROCEDURES | FUNCTIONS => {
                let routine_type = if folder == PROCEDURES { "PROCEDURE" } else { "FUNCTION" };
                let rows = query(
                    conn,
                    "SELECT ROUTINE_NAME AS name FROM information_schema.ROUTINES \
                     WHERE ROUTINE_SCHEMA = ? AND ROUTINE_TYPE = ? ORDER BY ROUTINE_NAME",
                    vec![db.as_str().into(), routine_type.into()],
                )
                .await?;
                Ok(object_nodes(path, folder, names(&rows)))
            }
            _ => Err(missing()),
        },
        [db, folder, object] if folder == TABLES || folder == VIEWS => {
            let rows = query(
                conn,
                "SELECT COLUMN_NAME AS name, COLUMN_TYPE AS col_type, IS_NULLABLE AS nullable, COLUMN_KEY AS col_key \
                 FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? \
                 ORDER BY ORDINAL_POSITION",
                vec![db.as_str().into(), object.as_str().into()],
            )
            .await?;
            let columns = rows.iter().map(|r| (text(r, 0), text(r, 1), text(r, 2), text(r, 3)));
            Ok(table_children(path, folder == TABLES, columns))
        }
        [db, folder, object, last] if folder == TABLES && last == INDEXES => {
            let rows = query(
                conn,
                "SELECT INDEX_NAME AS name, COLUMN_NAME AS col FROM information_schema.STATISTICS \
                 WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? ORDER BY INDEX_NAME, SEQ_IN_INDEX",
                vec![db.as_str().into(), object.as_str().into()],
            )
            .await?;
            Ok(index_nodes(path, rows.iter().map(|r| (text(r, 0), text(r, 1)))))
        }
        _ => Err(missing()),
    }
}

fn missing() -> String {
    "That schema item does not exist.".into()
}

/// Runs a catalog query with bound parameters. A server error comes back as no rows, so that
/// level shows empty; only a failure of the connection itself is an error.
async fn query(conn: &mut Conn, sql: &str, params: Vec<Value>) -> Result<Vec<Row>, String> {
    match conn.exec::<Row, _, _>(sql, params).await {
        Ok(rows) => Ok(rows),
        Err(mysql_async::Error::Server(_)) => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    }
}

/// A cell as text. `information_schema` columns arrive as VARBINARY or BLOB on some versions and
/// as numbers on others, so this reads whichever came; NULL is `None`.
fn text(row: &Row, index: usize) -> Option<String> {
    match row.as_ref(index)? {
        Value::NULL => None,
        Value::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        Value::Int(n) => Some(n.to_string()),
        Value::UInt(n) => Some(n.to_string()),
        _ => None,
    }
}

fn names(rows: &[Row]) -> Vec<String> {
    rows.iter().filter_map(|r| text(r, 0)).collect()
}

fn node(parent: &[String], name: String, kind: SchemaKind, expandable: bool) -> SchemaNode {
    let mut path = parent.to_vec();
    path.push(name.clone());
    SchemaNode { name, kind, path, expandable, detail: None, primary_key: false, nullable: None }
}

/// The database nodes for `names`, without the system databases.
fn database_nodes(parent: &[String], names: Vec<String>) -> Vec<SchemaNode> {
    names
        .into_iter()
        .filter(|n| !HIDDEN.iter().any(|h| n.eq_ignore_ascii_case(h)))
        .map(|n| node(parent, n, SchemaKind::Database, true))
        .collect()
}

fn folder_nodes(parent: &[String]) -> Vec<SchemaNode> {
    [TABLES, VIEWS, PROCEDURES, FUNCTIONS]
        .into_iter()
        .map(|f| node(parent, f.to_string(), SchemaKind::Folder, true))
        .collect()
}

/// The objects of a folder. Tables and views expand to their columns; routines are leaves.
fn object_nodes(parent: &[String], folder: &str, names: Vec<String>) -> Vec<SchemaNode> {
    let (kind, expandable) = match folder {
        TABLES => (SchemaKind::Table, true),
        VIEWS => (SchemaKind::View, true),
        PROCEDURES => (SchemaKind::Procedure, false),
        _ => (SchemaKind::Function, false),
    };
    names.into_iter().map(|n| node(parent, n, kind, expandable)).collect()
}

/// A table's or view's columns, then an Indexes folder for a table (a view has no indexes).
/// Each column is (name, `COLUMN_TYPE`, `IS_NULLABLE`, `COLUMN_KEY`).
fn table_children(
    parent: &[String],
    is_table: bool,
    columns: impl Iterator<Item = (Option<String>, Option<String>, Option<String>, Option<String>)>,
) -> Vec<SchemaNode> {
    let mut nodes: Vec<SchemaNode> = columns
        .filter_map(|(name, column_type, nullable, key)| {
            let mut column = node(parent, name?, SchemaKind::Column, false);
            column.detail = column_type.filter(|t| !t.is_empty());
            column.nullable = nullable.map(|n| n.eq_ignore_ascii_case("YES"));
            column.primary_key = key.as_deref() == Some("PRI");
            Some(column)
        })
        .collect();
    if is_table {
        nodes.push(node(parent, INDEXES.to_string(), SchemaKind::Folder, true));
    }
    nodes
}

/// One node per index, its detail the key columns in order. Rows are (index name, column) in key
/// order; a functional key part has no column name and shows as `(expression)`.
fn index_nodes(parent: &[String], rows: impl Iterator<Item = (Option<String>, Option<String>)>) -> Vec<SchemaNode> {
    let mut nodes: Vec<SchemaNode> = Vec::new();
    for (index, column) in rows {
        let Some(index) = index else { continue };
        let column = column.unwrap_or_else(|| "(expression)".to_string());
        match nodes.last_mut() {
            Some(last) if last.name == index => {
                let detail = last.detail.get_or_insert_with(String::new);
                detail.push_str(", ");
                detail.push_str(&column);
            }
            _ => {
                let mut n = node(parent, index, SchemaKind::Index, false);
                n.detail = Some(column);
                nodes.push(n);
            }
        }
    }
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    fn s(v: &str) -> Option<String> {
        Some(v.to_string())
    }

    #[test]
    fn system_databases_are_hidden_in_any_case() {
        let nodes = database_nodes(
            &[],
            ["app", "information_schema", "Mysql", "PERFORMANCE_SCHEMA", "sys", "shop"].map(String::from).to_vec(),
        );
        let names: Vec<&str> = nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["app", "shop"]);
        assert!(nodes.iter().all(|n| n.kind == SchemaKind::Database && n.expandable));
        assert_eq!(nodes[1].path, p(&["shop"]));
    }

    #[test]
    fn a_database_lists_the_four_folders() {
        let nodes = folder_nodes(&p(&["app"]));
        let names: Vec<&str> = nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["Tables", "Views", "Procedures", "Functions"]);
        assert!(nodes.iter().all(|n| n.kind == SchemaKind::Folder && n.expandable));
        assert_eq!(nodes[3].path, p(&["app", "Functions"]));
    }

    #[test]
    fn objects_take_their_kind_and_expandability_from_the_folder() {
        let parent = p(&["app", "Tables"]);
        let t = object_nodes(&parent, TABLES, vec!["users".into()]);
        assert_eq!((t[0].kind, t[0].expandable), (SchemaKind::Table, true));
        assert_eq!(t[0].path, p(&["app", "Tables", "users"]));
        let v = object_nodes(&p(&["app", "Views"]), VIEWS, vec!["v".into()]);
        assert_eq!((v[0].kind, v[0].expandable), (SchemaKind::View, true));
        let pr = object_nodes(&p(&["app", "Procedures"]), PROCEDURES, vec!["sp".into()]);
        assert_eq!((pr[0].kind, pr[0].expandable), (SchemaKind::Procedure, false));
        let f = object_nodes(&p(&["app", "Functions"]), FUNCTIONS, vec!["fn".into()]);
        assert_eq!((f[0].kind, f[0].expandable), (SchemaKind::Function, false));
    }

    #[test]
    fn a_table_lists_columns_then_an_indexes_folder() {
        let parent = p(&["app", "Tables", "users"]);
        let columns = vec![
            (s("id"), s("bigint unsigned"), s("NO"), s("PRI")),
            (s("email"), s("varchar(255)"), s("YES"), s("UNI")),
            (None, s("int"), s("NO"), s("")),
        ];
        let nodes = table_children(&parent, true, columns.into_iter());
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes[0].kind, SchemaKind::Column);
        assert_eq!(nodes[0].detail.as_deref(), Some("bigint unsigned"));
        assert_eq!(nodes[0].nullable, Some(false));
        assert!(nodes[0].primary_key && !nodes[0].expandable);
        assert_eq!(nodes[1].nullable, Some(true));
        assert!(!nodes[1].primary_key);
        assert_eq!(nodes[1].path, p(&["app", "Tables", "users", "email"]));
        assert_eq!((nodes[2].name.as_str(), nodes[2].kind, nodes[2].expandable), ("Indexes", SchemaKind::Folder, true));
        assert_eq!(nodes[2].path, p(&["app", "Tables", "users", "Indexes"]));
    }

    #[test]
    fn a_view_has_columns_and_no_indexes_folder() {
        let nodes = table_children(&p(&["app", "Views", "v"]), false, vec![(s("a"), s("int"), s("YES"), None)].into_iter());
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].kind, SchemaKind::Column);
    }

    #[test]
    fn an_index_shows_its_columns_in_order() {
        let parent = p(&["app", "Tables", "users", "Indexes"]);
        let rows = vec![
            (s("PRIMARY"), s("id")),
            (s("by_name"), s("last")),
            (s("by_name"), s("first")),
            (s("by_lower"), None),
        ];
        let nodes = index_nodes(&parent, rows.into_iter());
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes[0].detail.as_deref(), Some("id"));
        assert_eq!(nodes[1].name, "by_name");
        assert_eq!(nodes[1].detail.as_deref(), Some("last, first"));
        assert_eq!(nodes[2].detail.as_deref(), Some("(expression)"));
        assert!(nodes.iter().all(|n| n.kind == SchemaKind::Index && !n.expandable));
        assert_eq!(nodes[1].path, p(&["app", "Tables", "users", "Indexes", "by_name"]));
    }
}
