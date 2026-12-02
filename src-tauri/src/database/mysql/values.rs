//! MySQL values in the wire format (docs/design/database.md section 3.36): numbers only when a
//! double holds them exactly, everything else as text, and binary always cut.
//!
//! The session runs statements with the text protocol, so every non-NULL value arrives as
//! `Value::Bytes` in its text form and the result column says how to read it. The other `Value`
//! variants (the binary protocol's) are converted too, so a prepared statement would work.

use mysql_async::consts::{ColumnFlags, ColumnType};
use mysql_async::{Column as MyColumn, Value};

use super::super::{Cell, Column, CutValue, FullCell};

pub const TEXT_CUT_BYTES: usize = 64 * 1024;
pub const BLOB_CUT_BYTES: usize = 256;
/// The largest integer a double holds exactly, so the page can show it as a number.
const MAX_SAFE_INTEGER: u128 = 1 << 53;
/// The character set number MySQL gives to binary strings (`binary`, `varbinary`, `blob`).
const BINARY_CHARSET: u16 = 63;

/// A cut cell's whole value, kept for the cell viewer and export.
#[derive(Debug, Clone, PartialEq)]
pub enum Full {
    Text(String),
    Binary(Vec<u8>),
}

/// How a column's bytes are read.
enum Kind {
    Integer,
    Real,
    Date,
    DateTime,
    Text,
    Binary,
}

fn kind(column: &MyColumn) -> Kind {
    use ColumnType::*;
    match column.column_type() {
        MYSQL_TYPE_TINY | MYSQL_TYPE_SHORT | MYSQL_TYPE_INT24 | MYSQL_TYPE_LONG
        | MYSQL_TYPE_LONGLONG => Kind::Integer,
        MYSQL_TYPE_FLOAT | MYSQL_TYPE_DOUBLE => Kind::Real,
        MYSQL_TYPE_BIT | MYSQL_TYPE_GEOMETRY | MYSQL_TYPE_VECTOR => Kind::Binary,
        MYSQL_TYPE_DATE | MYSQL_TYPE_NEWDATE => Kind::Date,
        MYSQL_TYPE_DATETIME
        | MYSQL_TYPE_DATETIME2
        | MYSQL_TYPE_TIMESTAMP
        | MYSQL_TYPE_TIMESTAMP2 => Kind::DateTime,
        // MySQL gives `JSON` the binary character set, so it has to be settled before that test.
        MYSQL_TYPE_JSON => Kind::Text,
        // TEXT is MYSQL_TYPE_BLOB with a text character set, so the type alone cannot tell text
        // from binary for the string types.
        MYSQL_TYPE_VARCHAR
        | MYSQL_TYPE_VAR_STRING
        | MYSQL_TYPE_STRING
        | MYSQL_TYPE_TINY_BLOB
        | MYSQL_TYPE_MEDIUM_BLOB
        | MYSQL_TYPE_LONG_BLOB
        | MYSQL_TYPE_BLOB
            if column.character_set() == BINARY_CHARSET
                && !column
                    .flags()
                    .intersects(ColumnFlags::ENUM_FLAG | ColumnFlags::SET_FLAG) =>
        {
            Kind::Binary
        }
        // DECIMAL, TIME, YEAR, ENUM, SET, and the character types.
        _ => Kind::Text,
    }
}

/// Converts one value. `column` is the result column the value came from.
pub fn convert(column: &MyColumn, value: &Value) -> (Cell, Option<Full>) {
    let kind = kind(column);
    match value {
        Value::NULL => (Cell::Null, None),
        Value::Bytes(bytes) => match kind {
            Kind::Binary => binary(bytes),
            Kind::Integer => (integer(bytes), None),
            Kind::Real => (real_text(bytes), None),
            Kind::Date => text(&String::from_utf8_lossy(bytes)),
            Kind::DateTime => text(&iso_datetime(&String::from_utf8_lossy(bytes))),
            Kind::Text => text(&String::from_utf8_lossy(bytes)),
        },
        Value::Int(v) => (integer_value(i128::from(*v)), None),
        Value::UInt(v) => (integer_value(i128::from(*v)), None),
        // The shortest text that round-trips the f32 keeps 0.1 as 0.1 rather than 0.10000000149.
        Value::Float(v) => (real_text(v.to_string().as_bytes()), None),
        Value::Double(v) => (real(*v), None),
        Value::Date(y, mo, d, h, mi, s, us) => (
            Cell::Text(date_value(&kind, *y, *mo, *d, *h, *mi, *s, *us)),
            None,
        ),
        Value::Time(neg, days, h, mi, s, us) => {
            (Cell::Text(time_value(*neg, *days, *h, *mi, *s, *us)), None)
        }
    }
}

/// Converts one value whole, for a drain to a file: text and binary of any length, never cut.
pub fn convert_whole(column: &MyColumn, value: &Value) -> FullCell {
    match (value, kind(column)) {
        (Value::Bytes(bytes), Kind::Binary) => FullCell::Binary(bytes.clone()),
        (Value::Bytes(bytes), Kind::Text) => {
            FullCell::Text(String::from_utf8_lossy(bytes).into_owned())
        }
        _ => {
            let (cell, full) = convert(column, value);
            whole(cell, full)
        }
    }
}

/// A converted value with its cut undone, as `result_snapshot` restores kept rows.
pub fn whole(cell: Cell, full: Option<Full>) -> FullCell {
    match (cell, full) {
        (_, Some(Full::Text(text))) => FullCell::Text(text),
        (_, Some(Full::Binary(bytes))) => FullCell::Binary(bytes),
        (Cell::Null, None) => FullCell::Null,
        (Cell::Bool(b), None) => FullCell::Bool(b),
        (Cell::Number(n), None) => FullCell::Number(n),
        (Cell::Text(text), None) => FullCell::Text(text),
        // A cut cell with no full value is binary short enough that its hex is whole.
        (Cell::Cut(cut), None) => FullCell::Binary(unhex(&cut.cut)),
    }
}

/// The page's column for a result column.
pub fn column_of(column: &MyColumn) -> Column {
    Column {
        name: column.name_str().into_owned(),
        type_name: type_name(column),
        nullable: Some(!column.flags().contains(ColumnFlags::NOT_NULL_FLAG)),
        json: column.column_type() == ColumnType::MYSQL_TYPE_JSON,
    }
}

/// A result column's type, lowercase, with `unsigned` where the flag is set. Result metadata
/// carries no length or precision; the schema tree has those.
pub fn type_name(column: &MyColumn) -> String {
    use ColumnType::*;
    let binary = column.character_set() == BINARY_CHARSET;
    let flags = column.flags();
    let (name, numeric) = match column.column_type() {
        MYSQL_TYPE_TINY => ("tinyint", true),
        MYSQL_TYPE_SHORT => ("smallint", true),
        MYSQL_TYPE_INT24 => ("mediumint", true),
        MYSQL_TYPE_LONG => ("int", true),
        MYSQL_TYPE_LONGLONG => ("bigint", true),
        MYSQL_TYPE_FLOAT => ("float", true),
        MYSQL_TYPE_DOUBLE => ("double", true),
        MYSQL_TYPE_DECIMAL | MYSQL_TYPE_NEWDECIMAL => ("decimal", true),
        MYSQL_TYPE_DATE | MYSQL_TYPE_NEWDATE => ("date", false),
        MYSQL_TYPE_TIME | MYSQL_TYPE_TIME2 => ("time", false),
        MYSQL_TYPE_DATETIME | MYSQL_TYPE_DATETIME2 => ("datetime", false),
        MYSQL_TYPE_TIMESTAMP | MYSQL_TYPE_TIMESTAMP2 => ("timestamp", false),
        MYSQL_TYPE_YEAR => ("year", false),
        MYSQL_TYPE_BIT => ("bit", false),
        MYSQL_TYPE_JSON => ("json", false),
        MYSQL_TYPE_GEOMETRY => ("geometry", false),
        MYSQL_TYPE_VECTOR => ("vector", false),
        MYSQL_TYPE_ENUM => ("enum", false),
        MYSQL_TYPE_SET => ("set", false),
        MYSQL_TYPE_NULL => ("", false),
        MYSQL_TYPE_VARCHAR | MYSQL_TYPE_VAR_STRING => {
            (if binary { "varbinary" } else { "varchar" }, false)
        }
        // ENUM and SET columns arrive as strings with a flag saying which.
        MYSQL_TYPE_STRING if flags.contains(ColumnFlags::ENUM_FLAG) => ("enum", false),
        MYSQL_TYPE_STRING if flags.contains(ColumnFlags::SET_FLAG) => ("set", false),
        MYSQL_TYPE_STRING => (if binary { "binary" } else { "char" }, false),
        MYSQL_TYPE_TINY_BLOB => (if binary { "tinyblob" } else { "tinytext" }, false),
        MYSQL_TYPE_MEDIUM_BLOB => (if binary { "mediumblob" } else { "mediumtext" }, false),
        MYSQL_TYPE_LONG_BLOB => (if binary { "longblob" } else { "longtext" }, false),
        MYSQL_TYPE_BLOB => (if binary { "blob" } else { "text" }, false),
        MYSQL_TYPE_UNKNOWN | MYSQL_TYPE_TYPED_ARRAY => ("", false),
    };
    if numeric && flags.contains(ColumnFlags::UNSIGNED_FLAG) {
        format!("{name} unsigned")
    } else {
        name.to_string()
    }
}

/// An integer's text. Past 2^53 a double cannot hold it, so it stays the decimal string.
fn integer(bytes: &[u8]) -> Cell {
    let text = String::from_utf8_lossy(bytes);
    match text.parse::<i128>() {
        Ok(v) => integer_value(v),
        Err(_) => Cell::Text(text.into_owned()),
    }
}

fn integer_value(v: i128) -> Cell {
    if v.unsigned_abs() <= MAX_SAFE_INTEGER {
        Cell::Number(v as f64)
    } else {
        Cell::Text(v.to_string())
    }
}

fn real_text(bytes: &[u8]) -> Cell {
    let text = String::from_utf8_lossy(bytes);
    match text.parse::<f64>() {
        Ok(v) => real(v),
        Err(_) => Cell::Text(text.into_owned()),
    }
}

fn real(f: f64) -> Cell {
    if f.is_finite() {
        Cell::Number(f)
    } else if f.is_nan() {
        Cell::Text("NaN".into())
    } else if f > 0.0 {
        Cell::Text("Infinity".into())
    } else {
        Cell::Text("-Infinity".into())
    }
}

fn text(s: &str) -> (Cell, Option<Full>) {
    if s.len() <= TEXT_CUT_BYTES {
        return (Cell::Text(s.to_string()), None);
    }
    let mut end = TEXT_CUT_BYTES;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    let cut = CutValue {
        cut: s[..end].to_string(),
        full_length: s.chars().count() as u64,
        binary: false,
    };
    (Cell::Cut(cut), Some(Full::Text(s.to_string())))
}

fn binary(bytes: &[u8]) -> (Cell, Option<Full>) {
    let cut = CutValue {
        cut: hex(&bytes[..bytes.len().min(BLOB_CUT_BYTES)]),
        full_length: bytes.len() as u64,
        binary: true,
    };
    (
        Cell::Cut(cut),
        (bytes.len() > BLOB_CUT_BYTES).then(|| Full::Binary(bytes.to_vec())),
    )
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0xf) as usize] as char);
    }
    out
}

pub fn unhex(digits: &str) -> Vec<u8> {
    digits
        .as_bytes()
        .chunks_exact(2)
        .filter_map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

/// `2024-01-02 03:04:05.123` as `2024-01-02T03:04:05.123`. A zero or partly zero date
/// (`0000-00-00 00:00:00`, which a permissive `sql_mode` stores) is not a calendar date, so it
/// stays the text the server sent rather than becoming a string no ISO parser accepts.
fn iso_datetime(s: &str) -> String {
    match s.split_once(' ') {
        Some((date, time)) if calendar_date(date) => format!("{date}T{time}"),
        _ => s.to_string(),
    }
}

/// Whether `YYYY-MM-DD` has a nonzero year, month, and day.
fn calendar_date(s: &str) -> bool {
    let mut parts = s.split('-').map(|p| p.parse::<u16>().unwrap_or(0));
    matches!((parts.next(), parts.next(), parts.next(), parts.next()), (Some(y), Some(m), Some(d), None) if y > 0 && m > 0 && d > 0)
}

#[allow(clippy::too_many_arguments)]
fn date_value(kind: &Kind, y: u16, mo: u8, d: u8, h: u8, mi: u8, s: u8, us: u32) -> String {
    let date = format!("{y:04}-{mo:02}-{d:02}");
    if matches!(kind, Kind::Date) || (!calendar_date(&date)) {
        return date;
    }
    let fraction = if us == 0 {
        String::new()
    } else {
        format!(".{us:06}")
    };
    format!("{date}T{h:02}:{mi:02}:{s:02}{fraction}")
}

/// `TIME` is already ISO 8601 as the server prints it; hours run past 24 for a duration.
fn time_value(negative: bool, days: u32, h: u8, mi: u8, s: u8, us: u32) -> String {
    let sign = if negative { "-" } else { "" };
    let fraction = if us == 0 {
        String::new()
    } else {
        format!(".{us:06}")
    };
    format!(
        "{sign}{:02}:{mi:02}:{s:02}{fraction}",
        days * 24 + u32::from(h)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(t: ColumnType, flags: ColumnFlags, charset: u16) -> MyColumn {
        MyColumn::new(t)
            .with_flags(flags)
            .with_character_set(charset)
    }

    fn plain(t: ColumnType) -> MyColumn {
        col(t, ColumnFlags::empty(), 45)
    }

    fn bytes(s: &str) -> Value {
        Value::Bytes(s.as_bytes().to_vec())
    }

    fn cell(column: &MyColumn, value: Value) -> Cell {
        convert(column, &value).0
    }

    #[test]
    fn integers_are_numbers_up_to_2_53() {
        let tiny = plain(ColumnType::MYSQL_TYPE_TINY);
        assert_eq!(cell(&tiny, bytes("1")), Cell::Number(1.0));
        assert_eq!(cell(&tiny, bytes("-128")), Cell::Number(-128.0));
        for t in [
            ColumnType::MYSQL_TYPE_SHORT,
            ColumnType::MYSQL_TYPE_INT24,
            ColumnType::MYSQL_TYPE_LONG,
        ] {
            assert_eq!(cell(&plain(t), bytes("-7")), Cell::Number(-7.0));
        }
        let big = plain(ColumnType::MYSQL_TYPE_LONGLONG);
        assert_eq!(
            cell(&big, bytes("9007199254740992")),
            Cell::Number(9007199254740992.0)
        );
        assert_eq!(
            cell(&big, bytes("9007199254740993")),
            Cell::Text("9007199254740993".into())
        );
        assert_eq!(
            cell(&big, bytes("-9223372036854775808")),
            Cell::Text("-9223372036854775808".into())
        );
        let unsigned = col(
            ColumnType::MYSQL_TYPE_LONGLONG,
            ColumnFlags::UNSIGNED_FLAG,
            63,
        );
        assert_eq!(
            cell(&unsigned, bytes("18446744073709551615")),
            Cell::Text("18446744073709551615".into())
        );
        assert_eq!(cell(&unsigned, bytes("42")), Cell::Number(42.0));
        assert_eq!(cell(&big, Value::NULL), Cell::Null);
    }

    #[test]
    fn reals_decimals_and_years() {
        assert_eq!(
            cell(&plain(ColumnType::MYSQL_TYPE_DOUBLE), bytes("1.5")),
            Cell::Number(1.5)
        );
        assert_eq!(
            cell(&plain(ColumnType::MYSQL_TYPE_FLOAT), bytes("0.1")),
            Cell::Number(0.1)
        );
        assert_eq!(
            cell(&plain(ColumnType::MYSQL_TYPE_FLOAT), bytes("1e30")),
            Cell::Number(1e30)
        );
        assert_eq!(
            cell(&plain(ColumnType::MYSQL_TYPE_DOUBLE), bytes("inf")),
            Cell::Text("Infinity".into())
        );
        let decimal = col(ColumnType::MYSQL_TYPE_NEWDECIMAL, ColumnFlags::empty(), 63);
        let digits = "12345678901234567890.123456789012345678";
        assert_eq!(cell(&decimal, bytes(digits)), Cell::Text(digits.into()));
        assert_eq!(cell(&decimal, bytes("-0.50")), Cell::Text("-0.50".into()));
        assert_eq!(
            cell(&plain(ColumnType::MYSQL_TYPE_YEAR), bytes("2024")),
            Cell::Text("2024".into())
        );
    }

    #[test]
    fn dates_and_times_are_iso_8601() {
        let date = col(ColumnType::MYSQL_TYPE_DATE, ColumnFlags::empty(), 63);
        assert_eq!(
            cell(&date, bytes("2024-01-02")),
            Cell::Text("2024-01-02".into())
        );
        assert_eq!(
            cell(&date, bytes("0000-00-00")),
            Cell::Text("0000-00-00".into())
        );
        for t in [
            ColumnType::MYSQL_TYPE_DATETIME,
            ColumnType::MYSQL_TYPE_TIMESTAMP,
        ] {
            let c = col(t, ColumnFlags::empty(), 63);
            assert_eq!(
                cell(&c, bytes("2024-01-02 03:04:05.123")),
                Cell::Text("2024-01-02T03:04:05.123".into())
            );
            assert_eq!(
                cell(&c, bytes("2024-01-02 03:04:05")),
                Cell::Text("2024-01-02T03:04:05".into())
            );
            assert_eq!(
                cell(&c, bytes("0000-00-00 00:00:00")),
                Cell::Text("0000-00-00 00:00:00".into())
            );
            assert_eq!(
                cell(&c, bytes("2024-00-05 00:00:00")),
                Cell::Text("2024-00-05 00:00:00".into())
            );
        }
        let time = col(ColumnType::MYSQL_TYPE_TIME, ColumnFlags::empty(), 63);
        assert_eq!(
            cell(&time, bytes("03:04:05.5")),
            Cell::Text("03:04:05.5".into())
        );
        assert_eq!(
            cell(&time, bytes("-838:59:59")),
            Cell::Text("-838:59:59".into())
        );
    }

    #[test]
    fn binary_values_are_told_by_charset() {
        let small = Value::Bytes(vec![0xde, 0xad]);
        let blob = col(ColumnType::MYSQL_TYPE_BLOB, ColumnFlags::BINARY_FLAG, 63);
        let (c, full) = convert(&blob, &small);
        assert_eq!(
            c,
            Cell::Cut(CutValue {
                cut: "dead".into(),
                full_length: 2,
                binary: true
            })
        );
        assert_eq!(full, None);

        let long = vec![7u8; 300];
        let (c, full) = convert(&blob, &Value::Bytes(long.clone()));
        match c {
            Cell::Cut(cut) => {
                assert!(cut.binary);
                assert_eq!(cut.full_length, 300);
                assert_eq!(cut.cut, "07".repeat(BLOB_CUT_BYTES));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(full, Some(Full::Binary(long)));

        // VARBINARY and BINARY(n) are strings with the binary charset; BIT and spatial types
        // are binary whatever their charset says.
        for t in [
            ColumnType::MYSQL_TYPE_VAR_STRING,
            ColumnType::MYSQL_TYPE_STRING,
            ColumnType::MYSQL_TYPE_VARCHAR,
        ] {
            assert!(matches!(
                cell(&col(t, ColumnFlags::empty(), 63), small.clone()),
                Cell::Cut(CutValue { binary: true, .. })
            ));
        }
        for t in [ColumnType::MYSQL_TYPE_BIT, ColumnType::MYSQL_TYPE_GEOMETRY] {
            assert!(matches!(
                cell(&plain(t), Value::Bytes(vec![1])),
                Cell::Cut(CutValue { binary: true, .. })
            ));
        }
        assert_eq!(
            cell(&plain(ColumnType::MYSQL_TYPE_BIT), Value::Bytes(vec![0x05])),
            Cell::Cut(CutValue {
                cut: "05".into(),
                full_length: 1,
                binary: true
            })
        );
    }

    #[test]
    fn text_is_cut_at_a_character_boundary() {
        // TEXT is a BLOB-typed column with a text charset.
        let text_col = plain(ColumnType::MYSQL_TYPE_BLOB);
        assert_eq!(cell(&text_col, bytes("héllo")), Cell::Text("héllo".into()));
        let long = "é".repeat(35 * 1024);
        let (c, full) = convert(&text_col, &bytes(&long));
        match c {
            Cell::Cut(cut) => {
                assert!(!cut.binary);
                assert_eq!(cut.full_length, 35 * 1024);
                assert_eq!(cut.cut.len(), TEXT_CUT_BYTES);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(full, Some(Full::Text(long)));
        // A cut that would land inside a three-byte character backs up to its start.
        let three = "€".repeat(30_000);
        let (c, _) = convert(&text_col, &bytes(&three));
        let Cell::Cut(cut) = c else { panic!() };
        assert_eq!(cut.cut.len(), 65_535);
        assert_eq!(cut.full_length, 30_000);
        // Invalid UTF-8 decodes lossily.
        assert_eq!(
            cell(
                &plain(ColumnType::MYSQL_TYPE_VAR_STRING),
                Value::Bytes(vec![b'a', 0xff])
            ),
            Cell::Text("a\u{fffd}".into())
        );
    }

    #[test]
    fn json_enum_and_set_are_text() {
        // MySQL reports JSON with the binary charset; it is still text.
        let json = col(ColumnType::MYSQL_TYPE_JSON, ColumnFlags::BINARY_FLAG, 63);
        assert_eq!(
            cell(&json, bytes("{\"a\": 1}")),
            Cell::Text("{\"a\": 1}".into())
        );
        assert!(column_of(&json.clone().with_name(b"doc")).json);
        let big = format!("[\"{}\"]", "x".repeat(70 * 1024));
        let (c, full) = convert(&json, &bytes(&big));
        assert!(matches!(c, Cell::Cut(CutValue { binary: false, .. })));
        assert_eq!(full, Some(Full::Text(big)));

        let en = col(ColumnType::MYSQL_TYPE_STRING, ColumnFlags::ENUM_FLAG, 45);
        assert_eq!(cell(&en, bytes("small")), Cell::Text("small".into()));
        let set = col(ColumnType::MYSQL_TYPE_STRING, ColumnFlags::SET_FLAG, 45);
        assert_eq!(cell(&set, bytes("a,b")), Cell::Text("a,b".into()));
        // Even with the binary charset an ENUM or SET stays text.
        let odd = col(ColumnType::MYSQL_TYPE_STRING, ColumnFlags::ENUM_FLAG, 63);
        assert_eq!(cell(&odd, bytes("small")), Cell::Text("small".into()));
        assert_eq!(
            cell(&plain(ColumnType::MYSQL_TYPE_ENUM), bytes("x")),
            Cell::Text("x".into())
        );
    }

    #[test]
    fn binary_protocol_values_convert_too() {
        let long = plain(ColumnType::MYSQL_TYPE_LONGLONG);
        assert_eq!(cell(&long, Value::Int(-3)), Cell::Number(-3.0));
        assert_eq!(
            cell(&long, Value::UInt(u64::MAX)),
            Cell::Text("18446744073709551615".into())
        );
        assert_eq!(
            cell(&plain(ColumnType::MYSQL_TYPE_FLOAT), Value::Float(0.1)),
            Cell::Number(0.1)
        );
        assert_eq!(
            cell(&plain(ColumnType::MYSQL_TYPE_DOUBLE), Value::Double(2.5)),
            Cell::Number(2.5)
        );
        let dt = plain(ColumnType::MYSQL_TYPE_DATETIME);
        assert_eq!(
            cell(&dt, Value::Date(2024, 1, 2, 3, 4, 5, 123_000)),
            Cell::Text("2024-01-02T03:04:05.123000".into())
        );
        assert_eq!(
            cell(&dt, Value::Date(0, 0, 0, 0, 0, 0, 0)),
            Cell::Text("0000-00-00".into())
        );
        assert_eq!(
            cell(
                &plain(ColumnType::MYSQL_TYPE_DATE),
                Value::Date(2024, 1, 2, 0, 0, 0, 0)
            ),
            Cell::Text("2024-01-02".into())
        );
        assert_eq!(
            cell(
                &plain(ColumnType::MYSQL_TYPE_TIME),
                Value::Time(true, 1, 2, 3, 4, 0)
            ),
            Cell::Text("-26:03:04".into())
        );
    }

    #[test]
    fn whole_values_are_never_cut() {
        let whole_of = |c: &MyColumn, v: Value| convert_whole(c, &v);
        let text_col = plain(ColumnType::MYSQL_TYPE_BLOB);
        let long = "é".repeat(TEXT_CUT_BYTES);
        assert_eq!(whole_of(&text_col, bytes(&long)), FullCell::Text(long));
        let blob = col(ColumnType::MYSQL_TYPE_BLOB, ColumnFlags::BINARY_FLAG, 63);
        let big = vec![7u8; 300];
        assert_eq!(
            whole_of(&blob, Value::Bytes(big.clone())),
            FullCell::Binary(big)
        );
        let small = vec![0xde, 0xad];
        assert_eq!(
            whole_of(&blob, Value::Bytes(small.clone())),
            FullCell::Binary(small)
        );
        let json = col(ColumnType::MYSQL_TYPE_JSON, ColumnFlags::BINARY_FLAG, 63);
        assert_eq!(whole_of(&json, bytes("[1]")), FullCell::Text("[1]".into()));
        assert_eq!(whole_of(&blob, Value::NULL), FullCell::Null);
        // Everything else shares the cut conversion's mapping.
        let unsigned = col(
            ColumnType::MYSQL_TYPE_LONGLONG,
            ColumnFlags::UNSIGNED_FLAG,
            63,
        );
        assert_eq!(
            whole_of(&unsigned, bytes("18446744073709551615")),
            FullCell::Text("18446744073709551615".into())
        );
        assert_eq!(whole_of(&unsigned, bytes("5")), FullCell::Number(5.0));
        let dt = plain(ColumnType::MYSQL_TYPE_DATETIME);
        assert_eq!(
            whole_of(&dt, bytes("2024-01-02 03:04:05")),
            FullCell::Text("2024-01-02T03:04:05".into())
        );
    }

    #[test]
    fn whole_undoes_a_cut() {
        let text_col = plain(ColumnType::MYSQL_TYPE_BLOB);
        let long = "x".repeat(TEXT_CUT_BYTES + 1);
        let (c, full) = convert(&text_col, &bytes(&long));
        assert_eq!(whole(c, full), FullCell::Text(long));
        let blob = col(ColumnType::MYSQL_TYPE_BLOB, ColumnFlags::BINARY_FLAG, 63);
        let (c, full) = convert(&blob, &Value::Bytes(vec![0xde, 0xad]));
        assert_eq!(whole(c, full), FullCell::Binary(vec![0xde, 0xad]));
        let big = vec![1u8; BLOB_CUT_BYTES + 1];
        let (c, full) = convert(&blob, &Value::Bytes(big.clone()));
        assert_eq!(whole(c, full), FullCell::Binary(big));
        assert_eq!(whole(Cell::Null, None), FullCell::Null);
        assert_eq!(
            whole(Cell::Text("a".into()), None),
            FullCell::Text("a".into())
        );
        assert_eq!(unhex("00ff10"), vec![0, 255, 16]);
    }

    #[test]
    fn columns_carry_type_names_and_flags() {
        let c = |t, flags, charset| column_of(&col(t, flags, charset).with_name(b"c"));
        let id = c(
            ColumnType::MYSQL_TYPE_LONGLONG,
            ColumnFlags::NOT_NULL_FLAG | ColumnFlags::UNSIGNED_FLAG,
            63,
        );
        assert_eq!(
            id,
            Column {
                name: "c".into(),
                type_name: "bigint unsigned".into(),
                nullable: Some(false),
                json: false
            }
        );
        assert_eq!(
            c(ColumnType::MYSQL_TYPE_TINY, ColumnFlags::empty(), 63).type_name,
            "tinyint"
        );
        assert_eq!(
            c(ColumnType::MYSQL_TYPE_TINY, ColumnFlags::empty(), 63).nullable,
            Some(true)
        );
        assert_eq!(
            c(
                ColumnType::MYSQL_TYPE_NEWDECIMAL,
                ColumnFlags::UNSIGNED_FLAG,
                63
            )
            .type_name,
            "decimal unsigned"
        );
        assert_eq!(
            c(ColumnType::MYSQL_TYPE_VAR_STRING, ColumnFlags::empty(), 45).type_name,
            "varchar"
        );
        assert_eq!(
            c(
                ColumnType::MYSQL_TYPE_VAR_STRING,
                ColumnFlags::BINARY_FLAG,
                63
            )
            .type_name,
            "varbinary"
        );
        assert_eq!(
            c(ColumnType::MYSQL_TYPE_STRING, ColumnFlags::empty(), 63).type_name,
            "binary"
        );
        assert_eq!(
            c(ColumnType::MYSQL_TYPE_STRING, ColumnFlags::ENUM_FLAG, 45).type_name,
            "enum"
        );
        assert_eq!(
            c(ColumnType::MYSQL_TYPE_BLOB, ColumnFlags::empty(), 45).type_name,
            "text"
        );
        assert_eq!(
            c(ColumnType::MYSQL_TYPE_BLOB, ColumnFlags::BINARY_FLAG, 63).type_name,
            "blob"
        );
        assert_eq!(
            c(ColumnType::MYSQL_TYPE_JSON, ColumnFlags::empty(), 63).type_name,
            "json"
        );
        assert_eq!(
            c(ColumnType::MYSQL_TYPE_TIMESTAMP2, ColumnFlags::empty(), 63).type_name,
            "timestamp"
        );
        assert_eq!(
            c(ColumnType::MYSQL_TYPE_GEOMETRY, ColumnFlags::empty(), 63).type_name,
            "geometry"
        );
        assert!(c(ColumnType::MYSQL_TYPE_JSON, ColumnFlags::empty(), 63).json);
        assert!(!c(ColumnType::MYSQL_TYPE_BLOB, ColumnFlags::empty(), 45).json);
    }
}
