//! Export formatting for the Database pane: a kept result as CSV, JSON, Markdown, or SQL
//! `INSERT` text (docs/design/database.md section 3.36). Pure functions over a `ResultSnapshot`;
//! the command layer decides whether the text goes to the clipboard or a file.

use serde::Deserialize;
use serde_json::{Map, Number, Value};

use super::types::{Column, Engine, FullCell, ResultSnapshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Csv,
    Json,
    Markdown,
    Insert,
}

/// The snapshot as text in `format`. `dialect` and `table` matter only to `Insert`: `dialect`
/// picks the identifier quoting and literal syntax, and `table` names the target (`result` when
/// blank), with dots separating a schema qualifier. Records are separated by line breaks with
/// none after the last.
pub fn format(snapshot: &ResultSnapshot, format: ExportFormat, dialect: Engine, table: &str) -> String {
    match format {
        ExportFormat::Csv => csv(snapshot),
        ExportFormat::Json => json(snapshot),
        ExportFormat::Markdown => markdown(snapshot),
        ExportFormat::Insert => insert(snapshot, dialect, table),
    }
}

/// Mirrors `columnKeys` in `src/databaseModel.ts`, so an exported file and the pane's JSON view
/// name a column alike: an empty name becomes `columnN`, and a repeat gets `_2`, `_3`, and so on.
fn column_keys(columns: &[Column]) -> Vec<String> {
    let mut used = std::collections::HashSet::new();
    columns
        .iter()
        .enumerate()
        .map(|(i, col)| {
            let base = if col.name.is_empty() { format!("column{}", i + 1) } else { col.name.clone() };
            let mut key = base.clone();
            let mut n = 2;
            while used.contains(&key) {
                key = format!("{base}_{n}");
                n += 1;
            }
            used.insert(key.clone());
            key
        })
        .collect()
}

/// A short row reads as NULL for the missing cells.
fn cell(row: &[FullCell], col: usize) -> &FullCell {
    row.get(col).unwrap_or(&FullCell::Null)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// A number as the page shows it (`String(n)`): no trailing `.0`, and `Infinity` spelled out.
fn number_text(n: f64) -> String {
    if n.is_nan() {
        "NaN".into()
    } else if n.is_infinite() {
        if n > 0.0 { "Infinity".into() } else { "-Infinity".into() }
    } else {
        format!("{n}")
    }
}

/// A cell as plain text, with `null_text` for NULL.
fn plain(cell: &FullCell, null_text: &str) -> String {
    match cell {
        FullCell::Null => null_text.to_string(),
        FullCell::Bool(b) => b.to_string(),
        FullCell::Number(n) => number_text(*n),
        FullCell::Text(s) => s.clone(),
        FullCell::Binary(b) => format!("0x{}", hex(b)),
    }
}

// ---- CSV -----------------------------------------------------------------------------------

fn csv_field(text: &str, force_quotes: bool) -> String {
    if force_quotes || text.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

fn csv(snapshot: &ResultSnapshot) -> String {
    let mut lines = Vec::with_capacity(snapshot.rows.len() + 1);
    lines.push(snapshot.columns.iter().map(|c| csv_field(&c.name, false)).collect::<Vec<_>>().join(","));
    for row in &snapshot.rows {
        let fields: Vec<String> = (0..snapshot.columns.len())
            .map(|i| match cell(row, i) {
                FullCell::Null => String::new(),
                // An empty string is quoted so an importer can tell it from NULL, which stays bare.
                FullCell::Text(s) => csv_field(s, s.is_empty()),
                other => csv_field(&plain(other, ""), false),
            })
            .collect();
        lines.push(fields.join(","));
    }
    lines.join("\r\n")
}

// ---- JSON ----------------------------------------------------------------------------------

fn number_value(n: f64) -> Value {
    // JSON has no NaN or infinity, so those travel as the same text the grid shows.
    if !n.is_finite() {
        return Value::String(number_text(n));
    }
    // 2^53 is where a double stops holding every integer; below it an integral value is exact.
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        return Value::Number(Number::from(n as i64));
    }
    Number::from_f64(n).map(Value::Number).unwrap_or_else(|| Value::String(number_text(n)))
}

fn json_value(col: &Column, cell: &FullCell) -> Value {
    match cell {
        FullCell::Null => Value::Null,
        FullCell::Bool(b) => Value::Bool(*b),
        FullCell::Number(n) => number_value(*n),
        FullCell::Text(s) => {
            // A JSON column that does not parse stays the text it has, as in the page's JSON view.
            if col.json {
                if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                    return parsed;
                }
            }
            Value::String(s.clone())
        }
        FullCell::Binary(b) => Value::String(format!("0x{}", hex(b))),
    }
}

fn json(snapshot: &ResultSnapshot) -> String {
    let keys = column_keys(&snapshot.columns);
    let rows: Vec<Value> = snapshot
        .rows
        .iter()
        .map(|row| {
            // serde_json's `preserve_order` feature keeps the columns in result order.
            let mut obj = Map::new();
            for (i, col) in snapshot.columns.iter().enumerate() {
                obj.insert(keys[i].clone(), json_value(col, cell(row, i)));
            }
            Value::Object(obj)
        })
        .collect();
    serde_json::to_string_pretty(&Value::Array(rows)).unwrap_or_else(|_| "[]".into())
}

// ---- Markdown ------------------------------------------------------------------------------

fn markdown_field(text: &str) -> String {
    text.replace("\r\n", "<br>").replace(['\r', '\n'], "<br>").replace('|', "\\|")
}

fn markdown(snapshot: &ResultSnapshot) -> String {
    if snapshot.columns.is_empty() {
        return String::new();
    }
    let line = |fields: Vec<String>| format!("| {} |", fields.join(" | "));
    let mut lines = Vec::with_capacity(snapshot.rows.len() + 2);
    lines.push(line(snapshot.columns.iter().map(|c| markdown_field(&c.name)).collect()));
    lines.push(line(vec!["---".to_string(); snapshot.columns.len()]));
    for row in &snapshot.rows {
        lines.push(line(
            (0..snapshot.columns.len()).map(|i| markdown_field(&plain(cell(row, i), "NULL"))).collect(),
        ));
    }
    lines.join("\n")
}

// ---- SQL INSERT ----------------------------------------------------------------------------

fn quote_ident(name: &str, dialect: Engine) -> String {
    match dialect {
        Engine::Sqlserver => format!("[{}]", name.replace(']', "]]")),
        Engine::Mysql => format!("`{}`", name.replace('`', "``")),
        Engine::Postgres | Engine::Sqlite => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

fn quote_table(table: &str, dialect: Engine) -> String {
    let table = table.trim();
    let table = if table.is_empty() { "result" } else { table };
    table.split('.').map(|part| quote_ident(part, dialect)).collect::<Vec<_>>().join(".")
}

fn sql_literal(cell: &FullCell, dialect: Engine) -> String {
    match cell {
        FullCell::Null => "NULL".into(),
        FullCell::Bool(b) => match dialect {
            Engine::Postgres | Engine::Mysql => if *b { "TRUE" } else { "FALSE" }.into(),
            Engine::Sqlite | Engine::Sqlserver => if *b { "1" } else { "0" }.into(),
        },
        FullCell::Number(n) => sql_number(*n, dialect),
        FullCell::Text(s) => {
            let quoted = format!("'{}'", s.replace('\'', "''"));
            // Without the N prefix SQL Server reads a literal in the database's code page, which
            // turns anything outside it into question marks.
            if dialect == Engine::Sqlserver && !s.is_ascii() { format!("N{quoted}") } else { quoted }
        }
        FullCell::Binary(b) => match dialect {
            Engine::Postgres => format!("'\\x{}'::bytea", hex(b)),
            Engine::Sqlserver => format!("0x{}", hex(b)),
            Engine::Sqlite | Engine::Mysql => format!("X'{}'", hex(b)),
        },
    }
}

fn sql_number(n: f64, dialect: Engine) -> String {
    if n.is_finite() {
        return number_text(n);
    }
    match dialect {
        // The text casts to the column's float type on insert.
        Engine::Postgres => format!("'{}'", number_text(n)),
        // SQLite reads an out-of-range literal as infinity, and has no NaN (it stores NULL).
        Engine::Sqlite if n.is_nan() => "NULL".into(),
        Engine::Sqlite => if n > 0.0 { "9e999" } else { "-9e999" }.into(),
        // These engines cannot store a non-finite float.
        Engine::Sqlserver | Engine::Mysql => "NULL".into(),
    }
}

fn insert(snapshot: &ResultSnapshot, dialect: Engine, table: &str) -> String {
    if snapshot.columns.is_empty() {
        return String::new();
    }
    let target = quote_table(table, dialect);
    let columns = column_keys(&snapshot.columns)
        .iter()
        .map(|k| quote_ident(k, dialect))
        .collect::<Vec<_>>()
        .join(", ");
    snapshot
        .rows
        .iter()
        .map(|row| {
            let values = (0..snapshot.columns.len())
                .map(|i| sql_literal(cell(row, i), dialect))
                .collect::<Vec<_>>()
                .join(", ");
            format!("INSERT INTO {target} ({columns}) VALUES ({values});")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(name: &str, json: bool) -> Column {
        Column { name: name.into(), type_name: String::new(), nullable: None, json }
    }

    fn text(s: &str) -> FullCell {
        FullCell::Text(s.into())
    }

    /// Covers NULL, an embedded quote and line break, a big integer (as text), binary, and a
    /// JSON column.
    fn sample() -> ResultSnapshot {
        ResultSnapshot {
            columns: vec![col("id", false), col("note", false), col("big", false), col("raw", false), col("doc", true)],
            rows: vec![
                vec![
                    FullCell::Number(1.0),
                    text("say \"hi\",\nbye"),
                    text("9007199254740993"),
                    FullCell::Binary(vec![0xde, 0xad]),
                    text("{\"a\":[1,2]}"),
                ],
                vec![FullCell::Number(2.5), FullCell::Null, FullCell::Null, FullCell::Null, text("not json")],
            ],
        }
    }

    #[test]
    fn csv_quotes_and_nulls() {
        let out = format(&sample(), ExportFormat::Csv, Engine::Sqlite, "");
        assert_eq!(
            out,
            "id,note,big,raw,doc\r\n\
             1,\"say \"\"hi\"\",\nbye\",9007199254740993,0xdead,\"{\"\"a\"\":[1,2]}\"\r\n\
             2.5,,,,not json"
        );
    }

    #[test]
    fn csv_distinguishes_empty_text_from_null() {
        let snap = ResultSnapshot {
            columns: vec![col("a", false), col("b", false)],
            rows: vec![vec![text(""), FullCell::Null]],
        };
        assert_eq!(format(&snap, ExportFormat::Csv, Engine::Sqlite, ""), "a,b\r\n\"\",");
    }

    #[test]
    fn json_types_and_embedded_json() {
        let out = format(&sample(), ExportFormat::Json, Engine::Sqlite, "");
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed[0]["id"], serde_json::json!(1));
        assert_eq!(parsed[0]["note"], serde_json::json!("say \"hi\",\nbye"));
        assert_eq!(parsed[0]["big"], serde_json::json!("9007199254740993"));
        assert_eq!(parsed[0]["raw"], serde_json::json!("0xdead"));
        assert_eq!(parsed[0]["doc"], serde_json::json!({ "a": [1, 2] }));
        assert_eq!(parsed[1]["id"], serde_json::json!(2.5));
        assert_eq!(parsed[1]["note"], Value::Null);
        assert_eq!(parsed[1]["doc"], serde_json::json!("not json"));
        // Keys keep the column order.
        let first = out.find("\"id\"").unwrap();
        assert!(first < out.find("\"note\"").unwrap() && out.find("\"raw\"").unwrap() < out.find("\"doc\"").unwrap());
    }

    #[test]
    fn json_empty_and_repeated_names_follow_the_page_rules() {
        let snap = ResultSnapshot {
            columns: vec![col("a", false), col("", false), col("a", false), col("a_2", false), col("a", false)],
            rows: vec![vec![
                FullCell::Number(1.0),
                FullCell::Number(2.0),
                FullCell::Number(3.0),
                FullCell::Number(4.0),
                FullCell::Bool(true),
            ]],
        };
        let parsed: Value = serde_json::from_str(&format(&snap, ExportFormat::Json, Engine::Sqlite, "")).unwrap();
        let keys: Vec<&String> = parsed[0].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["a", "column2", "a_2", "a_2_2", "a_3"]);
        assert_eq!(parsed[0]["a_3"], serde_json::json!(true));
    }

    #[test]
    fn json_non_finite_and_large_numbers() {
        let snap = ResultSnapshot {
            columns: vec![col("n", false)],
            rows: vec![vec![FullCell::Number(f64::NAN)], vec![FullCell::Number(f64::NEG_INFINITY)], vec![FullCell::Number(-0.5)]],
        };
        let parsed: Value = serde_json::from_str(&format(&snap, ExportFormat::Json, Engine::Sqlite, "")).unwrap();
        assert_eq!(parsed[0]["n"], serde_json::json!("NaN"));
        assert_eq!(parsed[1]["n"], serde_json::json!("-Infinity"));
        assert_eq!(parsed[2]["n"], serde_json::json!(-0.5));
    }

    #[test]
    fn empty_result_formats() {
        let snap = ResultSnapshot { columns: vec![col("a", false)], rows: vec![] };
        assert_eq!(format(&snap, ExportFormat::Json, Engine::Sqlite, ""), "[]");
        assert_eq!(format(&snap, ExportFormat::Csv, Engine::Sqlite, ""), "a");
        assert_eq!(format(&snap, ExportFormat::Markdown, Engine::Sqlite, ""), "| a |\n| --- |");
        assert_eq!(format(&snap, ExportFormat::Insert, Engine::Sqlite, ""), "");
    }

    #[test]
    fn markdown_escapes_pipes_and_line_breaks() {
        let snap = ResultSnapshot {
            columns: vec![col("a|b", false), col("c", false)],
            rows: vec![
                vec![text("x|y\r\nz\nw"), FullCell::Null],
                vec![FullCell::Binary(vec![1]), text("9007199254740993")],
            ],
        };
        assert_eq!(
            format(&snap, ExportFormat::Markdown, Engine::Sqlite, ""),
            "| a\\|b | c |\n| --- | --- |\n| x\\|y<br>z<br>w | NULL |\n| 0x01 | 9007199254740993 |"
        );
    }

    #[test]
    fn insert_per_dialect() {
        let snap = ResultSnapshot {
            columns: vec![col("id", false), col("name", false), col("raw", false), col("ok", false), col("name", false)],
            rows: vec![vec![
                FullCell::Number(7.0),
                text("O'Brien"),
                FullCell::Binary(vec![0xab, 0x01]),
                FullCell::Bool(true),
                FullCell::Null,
            ]],
        };
        assert_eq!(
            format(&snap, ExportFormat::Insert, Engine::Sqlite, "people"),
            "INSERT INTO \"people\" (\"id\", \"name\", \"raw\", \"ok\", \"name_2\") VALUES (7, 'O''Brien', X'ab01', 1, NULL);"
        );
        assert_eq!(
            format(&snap, ExportFormat::Insert, Engine::Postgres, "public.people"),
            "INSERT INTO \"public\".\"people\" (\"id\", \"name\", \"raw\", \"ok\", \"name_2\") VALUES (7, 'O''Brien', '\\xab01'::bytea, TRUE, NULL);"
        );
        assert_eq!(
            format(&snap, ExportFormat::Insert, Engine::Sqlserver, "dbo.People]x"),
            "INSERT INTO [dbo].[People]]x] ([id], [name], [raw], [ok], [name_2]) VALUES (7, 'O''Brien', 0xab01, 1, NULL);"
        );
    }

    #[test]
    fn insert_names_the_target_result_when_blank_and_prefixes_unicode_for_sql_server() {
        let snap = ResultSnapshot { columns: vec![col("", false)], rows: vec![vec![text("caf\u{e9}")]] };
        assert_eq!(
            format(&snap, ExportFormat::Insert, Engine::Sqlserver, "  "),
            "INSERT INTO [result] ([column1]) VALUES (N'caf\u{e9}');"
        );
        assert_eq!(
            format(&snap, ExportFormat::Insert, Engine::Postgres, ""),
            "INSERT INTO \"result\" (\"column1\") VALUES ('caf\u{e9}');"
        );
    }

    #[test]
    fn insert_non_finite_numbers() {
        let snap = ResultSnapshot { columns: vec![col("n", false)], rows: vec![vec![FullCell::Number(f64::INFINITY)], vec![FullCell::Number(f64::NAN)]] };
        assert_eq!(
            format(&snap, ExportFormat::Insert, Engine::Postgres, "t"),
            "INSERT INTO \"t\" (\"n\") VALUES ('Infinity');\nINSERT INTO \"t\" (\"n\") VALUES ('NaN');"
        );
        assert_eq!(
            format(&snap, ExportFormat::Insert, Engine::Sqlite, "t"),
            "INSERT INTO \"t\" (\"n\") VALUES (9e999);\nINSERT INTO \"t\" (\"n\") VALUES (NULL);"
        );
    }

    #[test]
    fn short_rows_read_as_null() {
        let snap = ResultSnapshot { columns: vec![col("a", false), col("b", false)], rows: vec![vec![FullCell::Number(1.0)]] };
        assert_eq!(format(&snap, ExportFormat::Csv, Engine::Sqlite, ""), "a,b\r\n1,");
    }
}
