//! SQL Server values in the wire format (docs/design/database.md section 3.36): numbers only when
//! a double holds them exactly, everything else as text, and binary always cut.

use tiberius::numeric::Numeric;
use tiberius::time::{Date, DateTime, DateTime2, DateTimeOffset, SmallDateTime, Time};
use tiberius::{ColumnData, ColumnType};

use super::super::{Cell, CutValue, FullCell};

pub const TEXT_CUT_BYTES: usize = 64 * 1024;
pub const BLOB_CUT_BYTES: usize = 256;
/// The largest integer a double holds exactly, so the page can show it as a number.
const MAX_SAFE_INTEGER: u64 = 1 << 53;

/// A cut cell's whole value, kept for the cell viewer and export.
#[derive(Debug, Clone, PartialEq)]
pub enum Full {
    Text(String),
    Binary(Vec<u8>),
}

/// Converts one value. `column` is the result column's type, needed because tiberius hands
/// `money` over as a double.
pub fn convert(column: ColumnType, data: &ColumnData<'_>) -> (Cell, Option<Full>) {
    let cell = match data {
        ColumnData::U8(v) => v.map(|v| Cell::Number(v.into())),
        ColumnData::I16(v) => v.map(|v| Cell::Number(v.into())),
        ColumnData::I32(v) => v.map(|v| Cell::Number(v.into())),
        ColumnData::I64(v) => v.map(|v| {
            if v.unsigned_abs() <= MAX_SAFE_INTEGER {
                Cell::Number(v as f64)
            } else {
                Cell::Text(v.to_string())
            }
        }),
        ColumnData::F32(v) => v.map(|v| real(v.into())),
        // tiberius decodes money as a double of the scaled integer, which is exact below about
        // 900 billion; four places show it as SQL Server does.
        ColumnData::F64(v) if matches!(column, ColumnType::Money | ColumnType::Money4) => {
            v.map(|v| Cell::Text(format!("{v:.4}")))
        }
        ColumnData::F64(v) => v.map(real),
        ColumnData::Bit(v) => v.map(Cell::Bool),
        ColumnData::String(v) => return v.as_deref().map_or((Cell::Null, None), text),
        ColumnData::Guid(v) => v.map(|v| Cell::Text(v.hyphenated().to_string().to_ascii_uppercase())),
        ColumnData::Binary(v) => return v.as_deref().map_or((Cell::Null, None), binary),
        ColumnData::Numeric(v) => v.map(|v| Cell::Text(numeric(v))),
        ColumnData::Xml(v) => return v.as_deref().map_or((Cell::Null, None), |x| text(x.as_ref())),
        ColumnData::DateTime(v) => v.map(|v| Cell::Text(datetime(v))),
        ColumnData::SmallDateTime(v) => v.map(|v| Cell::Text(smalldatetime(v))),
        ColumnData::Time(v) => v.map(|v| Cell::Text(time(v))),
        ColumnData::Date(v) => v.map(|v| Cell::Text(date(v))),
        ColumnData::DateTime2(v) => v.map(|v| Cell::Text(datetime2(v))),
        ColumnData::DateTimeOffset(v) => v.map(|v| Cell::Text(datetimeoffset(v))),
    };
    (cell.unwrap_or(Cell::Null), None)
}

/// Converts one value whole, for a drain to a file: text and binary of any length, never cut.
pub fn convert_whole(column: ColumnType, data: &ColumnData<'_>) -> FullCell {
    match data {
        ColumnData::String(v) => v.as_deref().map_or(FullCell::Null, |s| FullCell::Text(s.to_string())),
        ColumnData::Xml(v) => v.as_deref().map_or(FullCell::Null, |x| FullCell::Text(x.to_string())),
        ColumnData::Binary(v) => v.as_deref().map_or(FullCell::Null, |b| FullCell::Binary(b.to_vec())),
        _ => {
            let (cell, full) = convert(column, data);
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
    let cut = CutValue { cut: s[..end].to_string(), full_length: s.chars().count() as u64, binary: false };
    (Cell::Cut(cut), Some(Full::Text(s.to_string())))
}

fn binary(bytes: &[u8]) -> (Cell, Option<Full>) {
    let cut = CutValue {
        cut: hex(&bytes[..bytes.len().min(BLOB_CUT_BYTES)]),
        full_length: bytes.len() as u64,
        binary: true,
    };
    (Cell::Cut(cut), (bytes.len() > BLOB_CUT_BYTES).then(|| Full::Binary(bytes.to_vec())))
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

/// A decimal with every digit of its scale. tiberius's own formatting misplaces the sign of a
/// negative value whose integer part is 0, so this works from the scaled integer.
pub fn numeric(n: Numeric) -> String {
    let scale = n.scale() as usize;
    let digits = n.value().unsigned_abs().to_string();
    let sign = if n.value() < 0 { "-" } else { "" };
    if scale == 0 {
        return format!("{sign}{digits}");
    }
    let digits = format!("{digits:0>width$}", width = scale + 1);
    let (int, frac) = digits.split_at(digits.len() - scale);
    format!("{sign}{int}.{frac}")
}

/// The civil date `days` after 1970-01-01 (Howard Hinnant's `civil_from_days`).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// 0001-01-01 and 1900-01-01, the epochs of the TDS date types, as days from 1970-01-01.
const DAYS_TO_0001: i64 = -719_162;
const DAYS_TO_1900: i64 = -25_567;

fn ymd(days_from_1970: i64) -> String {
    let (y, m, d) = civil(days_from_1970);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `HH:MM:SS` and `scale` fraction digits from a count of 10^-scale seconds since midnight.
fn clock(increments: u64, scale: u8) -> String {
    let unit = 10u64.pow(scale as u32);
    let seconds = increments / unit;
    let fraction = increments % unit;
    let hms = format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60);
    if scale == 0 {
        hms
    } else {
        format!("{hms}.{fraction:0width$}", width = scale as usize)
    }
}

fn date(d: Date) -> String {
    ymd(DAYS_TO_0001 + i64::from(d.days()))
}

fn time(t: Time) -> String {
    clock(t.increments(), t.scale())
}

fn datetime2(dt: DateTime2) -> String {
    format!("{}T{}", date(dt.date()), time(dt.time()))
}

/// The stored value is UTC; the offset gives the local time it was written in, which is what
/// SQL Server shows.
fn datetimeoffset(dto: DateTimeOffset) -> String {
    let dt = dto.datetime2();
    let scale = dt.time().scale();
    let unit = 10i128.pow(scale as u32);
    let per_day = 86_400 * unit;
    let offset = i128::from(dto.offset());
    let total = (i128::from(dt.date().days()) * per_day) + i128::from(dt.time().increments()) + offset * 60 * unit;
    let days = total.div_euclid(per_day) as i64;
    let increments = total.rem_euclid(per_day) as u64;
    let sign = if offset < 0 { '-' } else { '+' };
    let minutes = offset.unsigned_abs();
    format!(
        "{}T{}{sign}{:02}:{:02}",
        ymd(DAYS_TO_0001 + days),
        clock(increments, scale),
        minutes / 60,
        minutes % 60
    )
}

/// `datetime` counts 1/300 seconds; SQL Server shows them rounded to milliseconds (.000, .003,
/// .007).
fn datetime(dt: DateTime) -> String {
    let ms = (u64::from(dt.seconds_fragments()) * 10 + 1) / 3;
    format!("{}T{}", ymd(DAYS_TO_1900 + i64::from(dt.days())), clock(ms, 3))
}

/// `smalldatetime` counts minutes.
fn smalldatetime(dt: SmallDateTime) -> String {
    let minutes = u64::from(dt.seconds_fragments());
    format!("{}T{}", ymd(DAYS_TO_1900 + i64::from(dt.days())), clock(minutes * 60, 0))
}

/// The type name a result column shows. TDS result metadata carries the type but not its length
/// or precision; the schema tree has those.
pub fn type_name(column: ColumnType) -> &'static str {
    match column {
        ColumnType::Null => "",
        ColumnType::Bit | ColumnType::Bitn => "bit",
        ColumnType::Int1 => "tinyint",
        ColumnType::Int2 => "smallint",
        ColumnType::Int4 | ColumnType::Intn => "int",
        ColumnType::Int8 => "bigint",
        ColumnType::Datetime4 => "smalldatetime",
        ColumnType::Float4 => "real",
        ColumnType::Float8 | ColumnType::Floatn => "float",
        ColumnType::Money => "money",
        ColumnType::Money4 => "smallmoney",
        ColumnType::Datetime | ColumnType::Datetimen => "datetime",
        ColumnType::Guid => "uniqueidentifier",
        ColumnType::Decimaln => "decimal",
        ColumnType::Numericn => "numeric",
        ColumnType::Daten => "date",
        ColumnType::Timen => "time",
        ColumnType::Datetime2 => "datetime2",
        ColumnType::DatetimeOffsetn => "datetimeoffset",
        ColumnType::BigVarBin => "varbinary",
        ColumnType::BigVarChar => "varchar",
        ColumnType::BigBinary => "binary",
        ColumnType::BigChar => "char",
        ColumnType::NVarchar => "nvarchar",
        ColumnType::NChar => "nchar",
        ColumnType::Xml => "xml",
        ColumnType::Udt => "udt",
        ColumnType::Text => "text",
        ColumnType::Image => "image",
        ColumnType::NText => "ntext",
        ColumnType::SSVariant => "sql_variant",
    }
}

/// A column's type as the schema tree shows it, from `sys.columns`: lengths for character and
/// binary types (`max` for -1, characters for the `n` types), precision and scale for decimals,
/// and the fraction digits for the time types.
pub fn type_detail(type_name: &str, max_length: i16, precision: u8, scale: u8) -> String {
    let lower = type_name.to_ascii_lowercase();
    match lower.as_str() {
        "varchar" | "char" | "varbinary" | "binary" | "nvarchar" | "nchar" => {
            let length = match max_length {
                -1 => "max".to_string(),
                n if lower.starts_with('n') => (n / 2).to_string(),
                n => n.to_string(),
            };
            format!("{type_name}({length})")
        }
        "decimal" | "numeric" => format!("{type_name}({precision},{scale})"),
        "datetime2" | "datetimeoffset" | "time" => format!("{type_name}({scale})"),
        _ => type_name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;

    fn cell(column: ColumnType, data: ColumnData<'_>) -> Cell {
        convert(column, &data).0
    }

    #[test]
    fn numbers_fit_a_double_or_become_text() {
        assert_eq!(cell(ColumnType::Int4, ColumnData::I32(Some(-7))), Cell::Number(-7.0));
        assert_eq!(cell(ColumnType::Int8, ColumnData::I64(Some(1 << 53))), Cell::Number(9007199254740992.0));
        assert_eq!(cell(ColumnType::Int8, ColumnData::I64(Some((1 << 53) + 1))), Cell::Text("9007199254740993".into()));
        assert_eq!(cell(ColumnType::Int8, ColumnData::I64(Some(i64::MIN))), Cell::Text(i64::MIN.to_string()));
        assert_eq!(cell(ColumnType::Floatn, ColumnData::F64(Some(f64::NAN))), Cell::Text("NaN".into()));
        assert_eq!(cell(ColumnType::Float8, ColumnData::F64(Some(1.5))), Cell::Number(1.5));
        assert_eq!(cell(ColumnType::Money, ColumnData::F64(Some(12345.6789))), Cell::Text("12345.6789".into()));
        assert_eq!(cell(ColumnType::Money4, ColumnData::F64(Some(-0.5))), Cell::Text("-0.5000".into()));
        assert_eq!(cell(ColumnType::Bitn, ColumnData::Bit(Some(true))), Cell::Bool(true));
        assert_eq!(cell(ColumnType::Intn, ColumnData::I32(None)), Cell::Null);
    }

    #[test]
    fn decimals_keep_every_digit() {
        let n = |v: i128, s: u8| numeric(Numeric::new_with_scale(v, s));
        assert_eq!(n(12345, 2), "123.45");
        assert_eq!(n(-5, 1), "-0.5");
        assert_eq!(n(-5, 3), "-0.005");
        assert_eq!(n(42, 0), "42");
        assert_eq!(n(10i128.pow(37) + 1, 10), "1000000000000000000000000000.0000000001");
    }

    #[test]
    fn dates_and_times_are_iso_8601() {
        // 2024-02-29 is 738_944 days after 0001-01-01.
        let day = Date::new(738_944);
        assert_eq!(date(day), "2024-02-29");
        assert_eq!(date(Date::new(0)), "0001-01-01");
        assert_eq!(time(Time::new(45_296_123_456_7, 7)), "12:34:56.1234567");
        assert_eq!(time(Time::new(45_296, 0)), "12:34:56");
        assert_eq!(datetime2(DateTime2::new(day, Time::new(5, 1))), "2024-02-29T00:00:00.5");
        // 23:30 UTC at +01:00 is 00:30 the next day.
        let late = DateTime2::new(day, Time::new(84_600, 0));
        assert_eq!(datetimeoffset(DateTimeOffset::new(late, 60)), "2024-03-01T00:30:00+01:00");
        assert_eq!(datetimeoffset(DateTimeOffset::new(DateTime2::new(day, Time::new(0, 0)), -330)), "2024-02-28T18:30:00-05:30");
        // 1900-01-01 plus one day and 300 ticks (one second) and two ticks (6.67 ms).
        assert_eq!(datetime(DateTime::new(1, 302)), "1900-01-02T00:00:01.007");
        assert_eq!(datetime(DateTime::new(-1, 0)), "1899-12-31T00:00:00.000");
        assert_eq!(smalldatetime(SmallDateTime::new(0, 61)), "1900-01-01T01:01:00");
    }

    #[test]
    fn guids_text_and_binary() {
        let id = tiberius::Uuid::parse_str("6f9619ff-8b86-d011-b42d-00c04fc964ff").unwrap();
        assert_eq!(cell(ColumnType::Guid, ColumnData::Guid(Some(id))), Cell::Text("6F9619FF-8B86-D011-B42D-00C04FC964FF".into()));

        let long = "é".repeat(TEXT_CUT_BYTES);
        let (cut, full) = convert(ColumnType::NVarchar, &ColumnData::String(Some(Cow::Borrowed(&long))));
        match cut {
            Cell::Cut(c) => {
                assert!(!c.binary);
                assert_eq!(c.full_length, TEXT_CUT_BYTES as u64);
                assert_eq!(c.cut.len(), TEXT_CUT_BYTES);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(full, Some(Full::Text(long.clone())));

        let small = [0xde, 0xad];
        let (cell, full) = convert(ColumnType::BigVarBin, &ColumnData::Binary(Some(Cow::Borrowed(&small))));
        assert_eq!(cell, Cell::Cut(CutValue { cut: "dead".into(), full_length: 2, binary: true }));
        assert_eq!(full, None);
        let big = vec![7u8; 300];
        let (cell, full) = convert(ColumnType::BigVarBin, &ColumnData::Binary(Some(Cow::Borrowed(&big))));
        assert!(matches!(cell, Cell::Cut(CutValue { full_length: 300, .. })));
        assert_eq!(full, Some(Full::Binary(big)));
        assert_eq!(unhex("00ff10"), vec![0, 255, 16]);
    }

    #[test]
    fn whole_values_are_never_cut() {
        let whole_of = |column, data: ColumnData<'_>| convert_whole(column, &data);
        let long = "é".repeat(TEXT_CUT_BYTES);
        assert_eq!(whole_of(ColumnType::NVarchar, ColumnData::String(Some(Cow::Borrowed(&long)))), FullCell::Text(long.clone()));
        let xml = tiberius::xml::XmlData::new("<a>".to_string() + &"b".repeat(TEXT_CUT_BYTES) + "</a>");
        let FullCell::Text(xml_text) = whole_of(ColumnType::Xml, ColumnData::Xml(Some(Cow::Owned(xml)))) else { panic!() };
        assert_eq!(xml_text.len(), TEXT_CUT_BYTES + 7);
        let big = vec![7u8; 300];
        assert_eq!(whole_of(ColumnType::BigVarBin, ColumnData::Binary(Some(Cow::Borrowed(&big)))), FullCell::Binary(big));
        let small = [0xde, 0xad];
        assert_eq!(whole_of(ColumnType::BigBinary, ColumnData::Binary(Some(Cow::Borrowed(&small)))), FullCell::Binary(small.to_vec()));
        assert_eq!(whole_of(ColumnType::NVarchar, ColumnData::String(None)), FullCell::Null);
        assert_eq!(whole_of(ColumnType::BigVarBin, ColumnData::Binary(None)), FullCell::Null);
        // Everything else shares the cut conversion's mapping.
        assert_eq!(whole_of(ColumnType::Int4, ColumnData::I32(Some(-7))), FullCell::Number(-7.0));
        assert_eq!(whole_of(ColumnType::Int8, ColumnData::I64(Some((1 << 53) + 1))), FullCell::Text("9007199254740993".into()));
        assert_eq!(whole_of(ColumnType::Money, ColumnData::F64(Some(1.5))), FullCell::Text("1.5000".into()));
        assert_eq!(whole_of(ColumnType::Bitn, ColumnData::Bit(Some(false))), FullCell::Bool(false));
        assert_eq!(whole_of(ColumnType::Intn, ColumnData::I32(None)), FullCell::Null);
    }

    #[test]
    fn whole_undoes_a_cut() {
        let long = "x".repeat(TEXT_CUT_BYTES + 1);
        let (cell, full) = convert(ColumnType::NVarchar, &ColumnData::String(Some(Cow::Borrowed(&long))));
        assert_eq!(whole(cell, full), FullCell::Text(long));
        let small = [0xde, 0xad];
        let (cell, full) = convert(ColumnType::BigVarBin, &ColumnData::Binary(Some(Cow::Borrowed(&small))));
        assert_eq!(whole(cell, full), FullCell::Binary(small.to_vec()));
        let big = vec![1u8; BLOB_CUT_BYTES + 1];
        let (cell, full) = convert(ColumnType::BigVarBin, &ColumnData::Binary(Some(Cow::Borrowed(&big))));
        assert_eq!(whole(cell, full), FullCell::Binary(big));
        assert_eq!(whole(Cell::Null, None), FullCell::Null);
        assert_eq!(whole(Cell::Text("a".into()), None), FullCell::Text("a".into()));
    }

    #[test]
    fn schema_types_show_length_and_precision() {
        assert_eq!(type_detail("nvarchar", 100, 0, 0), "nvarchar(50)");
        assert_eq!(type_detail("varchar", -1, 0, 0), "varchar(max)");
        assert_eq!(type_detail("varbinary", 16, 0, 0), "varbinary(16)");
        assert_eq!(type_detail("decimal", 9, 18, 4), "decimal(18,4)");
        assert_eq!(type_detail("datetime2", 8, 27, 7), "datetime2(7)");
        assert_eq!(type_detail("int", 4, 10, 0), "int");
        assert_eq!(type_name(ColumnType::DatetimeOffsetn), "datetimeoffset");
    }
}
