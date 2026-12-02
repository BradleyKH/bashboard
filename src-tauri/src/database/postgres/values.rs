//! PostgreSQL values to cells. tokio-postgres always asks for the binary result format, so each
//! type is decoded here from its binary form; types without a decoder show as their text when the
//! bytes are text (enums, citext) and as `\x` hex otherwise.

use std::net::{Ipv4Addr, Ipv6Addr};

use tokio_postgres::types::{FromSql, Kind, Type};
use tokio_postgres::Row;

use super::super::{Cell, CutValue, FullCell};

const TEXT_CUT_BYTES: usize = 64 * 1024;
const BLOB_CUT_BYTES: usize = 256;
/// The largest integer a double holds exactly, so the page can show it as a number.
const MAX_SAFE_INTEGER: u64 = 1 << 53;

/// A cut cell's whole value, kept for the cell viewer and export.
pub enum Full {
    Text(String),
    Binary(Vec<u8>),
}

/// A column's raw bytes, whatever its type, so every type goes through `decode`.
struct Raw<'a>(Option<&'a [u8]>);

impl<'a> FromSql<'a> for Raw<'a> {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Raw(Some(raw)))
    }

    fn from_sql_null(_: &Type) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Raw(None))
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    Binary(Vec<u8>),
}

pub fn convert_row(row: &Row) -> Result<Vec<(Cell, Option<Full>)>, tokio_postgres::Error> {
    (0..row.len())
        .map(|i| {
            let raw: Raw = row.try_get(i)?;
            Ok(to_cell(decode(row.columns()[i].type_(), raw.0)))
        })
        .collect()
}

/// A row with every value whole, for a drained export.
pub fn convert_row_whole(row: &Row) -> Result<Vec<FullCell>, tokio_postgres::Error> {
    (0..row.len())
        .map(|i| {
            let raw: Raw = row.try_get(i)?;
            Ok(to_whole(decode(row.columns()[i].type_(), raw.0)))
        })
        .collect()
}

pub fn to_whole(value: Value) -> FullCell {
    match value {
        Value::Null => FullCell::Null,
        Value::Bool(b) => FullCell::Bool(b),
        Value::Number(n) => FullCell::Number(n),
        Value::Text(text) => FullCell::Text(text),
        Value::Binary(bytes) => FullCell::Binary(bytes),
    }
}

pub fn to_cell(value: Value) -> (Cell, Option<Full>) {
    match value {
        Value::Null => (Cell::Null, None),
        Value::Bool(b) => (Cell::Bool(b), None),
        Value::Number(n) => (Cell::Number(n), None),
        Value::Text(text) => {
            if text.len() <= TEXT_CUT_BYTES {
                return (Cell::Text(text), None);
            }
            let mut end = TEXT_CUT_BYTES;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            let cut = CutValue {
                cut: text[..end].to_string(),
                full_length: text.chars().count() as u64,
                binary: false,
            };
            (Cell::Cut(cut), Some(Full::Text(text)))
        }
        Value::Binary(bytes) => {
            let cut = CutValue {
                cut: hex(&bytes[..bytes.len().min(BLOB_CUT_BYTES)]),
                full_length: bytes.len() as u64,
                binary: true,
            };
            let full = (bytes.len() > BLOB_CUT_BYTES).then_some(Full::Binary(bytes));
            (Cell::Cut(cut), full)
        }
    }
}

pub fn is_json(ty: &Type) -> bool {
    matches!(ty.oid(), JSON | JSONB)
}

const BOOL: u32 = 16;
const BYTEA: u32 = 17;
const CHAR: u32 = 18;
const NAME: u32 = 19;
const TEXT: u32 = 25;
const XML: u32 = 142;
const UNKNOWN: u32 = 705;
const BPCHAR: u32 = 1042;
const VARCHAR: u32 = 1043;
const CSTRING: u32 = 2275;
const INT8: u32 = 20;
const INT2: u32 = 21;
const INT4: u32 = 23;
const REGPROC: u32 = 24;
const OID: u32 = 26;
const XID: u32 = 28;
const CID: u32 = 29;
const JSON: u32 = 114;
const CIDR: u32 = 650;
const FLOAT4: u32 = 700;
const FLOAT8: u32 = 701;
const MACADDR8: u32 = 774;
const MONEY: u32 = 790;
const MACADDR: u32 = 829;
const INET: u32 = 869;
const DATE: u32 = 1082;
const TIME: u32 = 1083;
const TIMESTAMP: u32 = 1114;
const TIMESTAMPTZ: u32 = 1184;
const INTERVAL: u32 = 1186;
const TIMETZ: u32 = 1266;
const BIT: u32 = 1560;
const VARBIT: u32 = 1562;
const NUMERIC: u32 = 1700;
const REGPROCEDURE: u32 = 2202;
const REGOPER: u32 = 2203;
const REGOPERATOR: u32 = 2204;
const REGCLASS: u32 = 2205;
const REGTYPE: u32 = 2206;
const VOID: u32 = 2278;
const UUID: u32 = 2950;
const PG_LSN: u32 = 3220;
const JSONB: u32 = 3802;
const JSONPATH: u32 = 4072;
const XID8: u32 = 5069;

/// Decodes one value. Anything malformed shows as hex rather than failing the row.
pub fn decode(ty: &Type, raw: Option<&[u8]>) -> Value {
    let Some(raw) = raw else { return Value::Null };
    decode_bytes(ty, raw).unwrap_or_else(|| fallback(raw))
}

fn decode_bytes(ty: &Type, raw: &[u8]) -> Option<Value> {
    match ty.kind() {
        Kind::Array(element) => return Some(Value::Text(array_text(element, raw)?)),
        Kind::Range(element) => return Some(Value::Text(range_text(element, raw)?)),
        Kind::Multirange(element) => return Some(Value::Text(multirange_text(element, raw)?)),
        Kind::Domain(base) => return decode_bytes(base, raw),
        Kind::Composite(fields) => {
            let types: Vec<Type> = fields.iter().map(|f| f.type_().clone()).collect();
            return Some(Value::Text(record_text(&types, raw)?));
        }
        Kind::Enum(_) => return Some(Value::Text(String::from_utf8_lossy(raw).into_owned())),
        _ => {}
    }
    let value = match ty.oid() {
        BOOL => Value::Bool(*raw.first()? != 0),
        INT2 => Value::Number(i16::from_be_bytes(raw.try_into().ok()?) as f64),
        INT4 => Value::Number(i32::from_be_bytes(raw.try_into().ok()?) as f64),
        INT8 => integer(i64::from_be_bytes(raw.try_into().ok()?)),
        OID | XID | CID | REGPROC | REGPROCEDURE | REGOPER | REGOPERATOR | REGCLASS | REGTYPE => {
            Value::Number(u32::from_be_bytes(raw.try_into().ok()?) as f64)
        }
        XID8 => {
            let n = u64::from_be_bytes(raw.try_into().ok()?);
            if n <= MAX_SAFE_INTEGER {
                Value::Number(n as f64)
            } else {
                Value::Text(n.to_string())
            }
        }
        FLOAT4 => real(f32::from_be_bytes(raw.try_into().ok()?) as f64),
        FLOAT8 => real(f64::from_be_bytes(raw.try_into().ok()?)),
        NUMERIC => Value::Text(numeric(raw)?),
        MONEY => Value::Text(money(i64::from_be_bytes(raw.try_into().ok()?))),
        BYTEA => Value::Binary(raw.to_vec()),
        CHAR | NAME | TEXT | JSON | XML | UNKNOWN | BPCHAR | VARCHAR | CSTRING => {
            Value::Text(String::from_utf8_lossy(raw).into_owned())
        }
        // jsonb and jsonpath lead with a format version byte before their text.
        JSONB | JSONPATH => Value::Text(String::from_utf8_lossy(raw.get(1..)?).into_owned()),
        UUID => Value::Text(uuid(raw)?),
        DATE => Value::Text(date(i32::from_be_bytes(raw.try_into().ok()?))),
        TIME => Value::Text(time(i64::from_be_bytes(raw.try_into().ok()?))),
        TIMETZ => Value::Text(timetz(raw)?),
        TIMESTAMP => Value::Text(timestamp(i64::from_be_bytes(raw.try_into().ok()?), "")),
        TIMESTAMPTZ => Value::Text(timestamp(i64::from_be_bytes(raw.try_into().ok()?), "Z")),
        INTERVAL => Value::Text(interval(raw)?),
        INET | CIDR => Value::Text(inet(raw)?),
        MACADDR | MACADDR8 => Value::Text(
            raw.iter()
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(":"),
        ),
        BIT | VARBIT => Value::Text(bits(raw)?),
        PG_LSN => {
            let lsn = u64::from_be_bytes(raw.try_into().ok()?);
            Value::Text(format!("{:X}/{:X}", lsn >> 32, lsn & 0xffff_ffff))
        }
        VOID => Value::Text(String::new()),
        // RECORD (an anonymous ROW(...)) carries each field's type in its bytes.
        2249 => Value::Text(record_text(&[], raw)?),
        // Extension types (citext, hstore, PostGIS) and the rest without a decoder.
        _ => return None,
    };
    Some(value)
}

/// Text when the bytes read as text, else hex in Postgres's own `\x` form.
fn fallback(raw: &[u8]) -> Value {
    match std::str::from_utf8(raw) {
        Ok(text)
            if !text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r')) =>
        {
            Value::Text(text.to_string())
        }
        _ => Value::Text(format!("\\x{}", hex(raw))),
    }
}

fn integer(n: i64) -> Value {
    if n.unsigned_abs() <= MAX_SAFE_INTEGER {
        Value::Number(n as f64)
    } else {
        Value::Text(n.to_string())
    }
}

fn real(f: f64) -> Value {
    if f.is_finite() {
        Value::Number(f)
    } else if f.is_nan() {
        Value::Text("NaN".into())
    } else if f > 0.0 {
        Value::Text("Infinity".into())
    } else {
        Value::Text("-Infinity".into())
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Some(head)
    }
    fn i16(&mut self) -> Option<i16> {
        Some(i16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }
    fn i32(&mut self) -> Option<i32> {
        Some(i32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_be_bytes(self.take(8)?.try_into().ok()?))
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    /// A length-prefixed value, None inside for SQL NULL.
    fn value(&mut self) -> Option<Option<&'a [u8]>> {
        let len = self.i32()?;
        if len < 0 {
            return Some(None);
        }
        Some(Some(self.take(len as usize)?))
    }
}

/// `numeric` keeps every digit: base-10000 digits, a weight, a sign, and a display scale.
fn numeric(raw: &[u8]) -> Option<String> {
    let mut r = Reader(raw);
    let ndigits = r.i16()?.max(0) as usize;
    let weight = r.i16()? as i32;
    let sign = r.i16()? as u16;
    let dscale = r.i16()?.max(0) as usize;
    let digits = (0..ndigits).map(|_| r.i16()).collect::<Option<Vec<_>>>()?;
    match sign {
        0xC000 => return Some("NaN".into()),
        0xD000 => return Some("Infinity".into()),
        0xF000 => return Some("-Infinity".into()),
        _ => {}
    }
    let digit = |i: i32| {
        if i >= 0 && (i as usize) < digits.len() {
            digits[i as usize]
        } else {
            0
        }
    };
    let mut out = String::new();
    if sign == 0x4000 {
        out.push('-');
    }
    if weight < 0 {
        out.push('0');
    } else {
        out.push_str(&digit(0).to_string());
        for i in 1..=weight {
            out.push_str(&format!("{:04}", digit(i)));
        }
    }
    if dscale > 0 {
        let mut fraction = String::new();
        let mut i = weight + 1;
        while fraction.len() < dscale {
            fraction.push_str(&format!("{:04}", digit(i)));
            i += 1;
        }
        fraction.truncate(dscale);
        out.push('.');
        out.push_str(&fraction);
    }
    if out == "-0" || (out.starts_with("-0.") && out[3..].bytes().all(|b| b == b'0')) {
        out.remove(0);
    }
    Some(out)
}

/// `money` is an integer count of cents; two decimals matches the usual `lc_monetary`.
fn money(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

fn uuid(raw: &[u8]) -> Option<String> {
    if raw.len() != 16 {
        return None;
    }
    let h = hex(raw);
    Some(format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    ))
}

/// Days since 1970-01-01 to a proleptic Gregorian (year, month, day).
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

/// Postgres counts dates and timestamps from 2000-01-01.
const PG_EPOCH_DAYS: i64 = 10_957;
const DAY_MICROS: i64 = 86_400_000_000;

fn ymd(days_since_2000: i64) -> String {
    let (year, month, day) = civil(days_since_2000 + PG_EPOCH_DAYS);
    if year <= 0 {
        format!("{:04}-{month:02}-{day:02} BC", 1 - year)
    } else {
        format!("{year:04}-{month:02}-{day:02}")
    }
}

fn date(days: i32) -> String {
    match days {
        i32::MAX => "infinity".into(),
        i32::MIN => "-infinity".into(),
        d => ymd(d as i64),
    }
}

fn time(micros: i64) -> String {
    let secs = micros.div_euclid(1_000_000);
    let frac = micros.rem_euclid(1_000_000);
    let mut out = format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60);
    if frac > 0 {
        let digits = format!("{frac:06}");
        out.push('.');
        out.push_str(digits.trim_end_matches('0'));
    }
    out
}

fn timetz(raw: &[u8]) -> Option<String> {
    let mut r = Reader(raw);
    let micros = r.i64()?;
    // The zone is stored as seconds west of UTC, the opposite sign of an ISO offset.
    let east = -(r.i32()? as i64);
    let sign = if east < 0 { '-' } else { '+' };
    let abs = east.abs();
    let mut offset = format!("{sign}{:02}:{:02}", abs / 3600, abs / 60 % 60);
    if abs % 60 != 0 {
        offset.push_str(&format!(":{:02}", abs % 60));
    }
    Some(format!("{}{offset}", time(micros)))
}

fn timestamp(micros: i64, zone: &str) -> String {
    match micros {
        i64::MAX => "infinity".into(),
        i64::MIN => "-infinity".into(),
        m => {
            let days = m.div_euclid(DAY_MICROS);
            let date = ymd(days);
            let time = time(m.rem_euclid(DAY_MICROS));
            match date.strip_suffix(" BC") {
                Some(date) => format!("{date}T{time}{zone} BC"),
                None => format!("{date}T{time}{zone}"),
            }
        }
    }
}

/// An ISO 8601 duration, as Postgres prints with `IntervalStyle = iso_8601`.
fn interval(raw: &[u8]) -> Option<String> {
    let mut r = Reader(raw);
    let micros = r.i64()?;
    let days = r.i32()?;
    let months = r.i32()?;
    let mut out = String::from("P");
    if months / 12 != 0 {
        out.push_str(&format!("{}Y", months / 12));
    }
    if months % 12 != 0 {
        out.push_str(&format!("{}M", months % 12));
    }
    if days != 0 {
        out.push_str(&format!("{days}D"));
    }
    if micros != 0 {
        out.push('T');
        let sign = if micros < 0 { "-" } else { "" };
        let abs = micros.unsigned_abs();
        let (hours, minutes, secs, frac) = (
            abs / 3_600_000_000,
            abs / 60_000_000 % 60,
            abs / 1_000_000 % 60,
            abs % 1_000_000,
        );
        if hours != 0 {
            out.push_str(&format!("{sign}{hours}H"));
        }
        if minutes != 0 {
            out.push_str(&format!("{sign}{minutes}M"));
        }
        if secs != 0 || frac != 0 {
            out.push_str(&format!("{sign}{secs}"));
            if frac != 0 {
                out.push('.');
                out.push_str(format!("{frac:06}").trim_end_matches('0'));
            }
            out.push('S');
        }
    }
    if out == "P" {
        out.push_str("T0S");
    }
    Some(out)
}

fn inet(raw: &[u8]) -> Option<String> {
    let mut r = Reader(raw);
    let family = r.u8()?;
    let bits = r.u8()?;
    let is_cidr = r.u8()? != 0;
    let len = r.u8()? as usize;
    let addr = r.take(len)?;
    let (text, max) = match family {
        2 => (
            Ipv4Addr::from(<[u8; 4]>::try_from(addr).ok()?).to_string(),
            32,
        ),
        3 => (
            Ipv6Addr::from(<[u8; 16]>::try_from(addr).ok()?).to_string(),
            128,
        ),
        _ => return None,
    };
    Some(if is_cidr || bits != max {
        format!("{text}/{bits}")
    } else {
        text
    })
}

fn bits(raw: &[u8]) -> Option<String> {
    let mut r = Reader(raw);
    let count = r.i32()?.max(0) as usize;
    let bytes = r.0;
    (0..count)
        .map(|i| {
            bytes
                .get(i / 8)
                .map(|b| if b & (0x80 >> (i % 8)) != 0 { '1' } else { '0' })
        })
        .collect()
}

/// A value as it would sit inside an array or record literal, None for NULL.
fn element_text(ty: &Type, raw: Option<&[u8]>) -> Option<String> {
    match decode(ty, raw) {
        Value::Null => None,
        Value::Bool(b) => Some(if b { "t" } else { "f" }.into()),
        Value::Number(n) => Some(n.to_string()),
        Value::Text(text) => Some(text),
        Value::Binary(bytes) => Some(format!("\\x{}", hex(&bytes))),
    }
}

fn quote_array_element(text: &str) -> String {
    let plain = !text.is_empty()
        && !text.eq_ignore_ascii_case("NULL")
        && !text
            .chars()
            .any(|c| matches!(c, '{' | '}' | ',' | '"' | '\\') || c.is_whitespace());
    if plain {
        return text.to_string();
    }
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn quote_record_field(text: &str) -> String {
    let plain = !text.is_empty()
        && !text
            .chars()
            .any(|c| matches!(c, '(' | ')' | ',' | '"' | '\\') || c.is_whitespace());
    if plain {
        return text.to_string();
    }
    format!("\"{}\"", text.replace('"', "\"\"").replace('\\', "\\\\"))
}

fn array_text(element: &Type, raw: &[u8]) -> Option<String> {
    let mut r = Reader(raw);
    let ndim = r.i32()?.max(0) as usize;
    let _has_null = r.i32()?;
    let _element_oid = r.u32()?;
    let mut dims = Vec::with_capacity(ndim);
    for _ in 0..ndim {
        dims.push((r.i32()?.max(0) as usize, r.i32()?));
    }
    if ndim == 0 {
        return Some("{}".into());
    }
    let mut prefix = String::new();
    if dims.iter().any(|&(_, lower)| lower != 1) {
        for &(len, lower) in &dims {
            prefix.push_str(&format!("[{}:{}]", lower, lower + len as i32 - 1));
        }
        prefix.push('=');
    }
    let total: usize = dims.iter().map(|&(len, _)| len).product();
    let mut items = Vec::with_capacity(total);
    for _ in 0..total {
        let text = element_text(element, r.value()?);
        items.push(text.map_or_else(|| "NULL".to_string(), |t| quote_array_element(&t)));
    }
    let lens: Vec<usize> = dims.iter().map(|&(len, _)| len).collect();
    let mut next = 0;
    Some(format!("{prefix}{}", nest(&lens, &items, &mut next)))
}

fn nest(lens: &[usize], items: &[String], next: &mut usize) -> String {
    let parts: Vec<String> = (0..lens[0])
        .map(|_| {
            if lens.len() == 1 {
                let item = items.get(*next).cloned().unwrap_or_default();
                *next += 1;
                item
            } else {
                nest(&lens[1..], items, next)
            }
        })
        .collect();
    format!("{{{}}}", parts.join(","))
}

/// A record's fields. Each carries its type's oid; `types` names them when the oid is not a
/// built-in type tokio-postgres knows.
fn record_text(types: &[Type], raw: &[u8]) -> Option<String> {
    let mut r = Reader(raw);
    let count = r.i32()?.max(0) as usize;
    let mut fields = Vec::with_capacity(count);
    for i in 0..count {
        let oid = r.u32()?;
        let ty = types
            .get(i)
            .cloned()
            .or_else(|| Type::from_oid(oid))
            .unwrap_or(Type::UNKNOWN);
        fields.push(
            element_text(&ty, r.value()?).map_or_else(String::new, |t| quote_record_field(&t)),
        );
    }
    Some(format!("({})", fields.join(",")))
}

fn quote_range_bound(text: &str) -> String {
    let special =
        |c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | '"' | '\\') || c.is_whitespace();
    if !text.is_empty() && !text.chars().any(special) {
        return text.to_string();
    }
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn range_text(element: &Type, raw: &[u8]) -> Option<String> {
    let mut r = Reader(raw);
    let flags = r.u8()?;
    if flags & 0x01 != 0 {
        return Some("empty".into());
    }
    let bound = |r: &mut Reader, infinite: bool| -> Option<String> {
        if infinite {
            return Some(String::new());
        }
        Some(quote_range_bound(
            &element_text(element, r.value()?).unwrap_or_default(),
        ))
    };
    let lower = bound(&mut r, flags & 0x08 != 0)?;
    let upper = bound(&mut r, flags & 0x10 != 0)?;
    let open = if flags & 0x02 != 0 { '[' } else { '(' };
    let close = if flags & 0x04 != 0 { ']' } else { ')' };
    Some(format!("{open}{lower},{upper}{close}"))
}

fn multirange_text(element: &Type, raw: &[u8]) -> Option<String> {
    let mut r = Reader(raw);
    let count = r.i32()?.max(0) as usize;
    let ranges = (0..count)
        .map(|_| range_text(element, r.value()??))
        .collect::<Option<Vec<_>>>()?;
    Some(format!("{{{}}}", ranges.join(",")))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn numeric_bytes(weight: i16, sign: u16, dscale: i16, digits: &[i16]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend((digits.len() as i16).to_be_bytes());
        out.extend(weight.to_be_bytes());
        out.extend(sign.to_be_bytes());
        out.extend(dscale.to_be_bytes());
        for d in digits {
            out.extend(d.to_be_bytes());
        }
        out
    }

    #[test]
    fn numeric_keeps_every_digit() {
        assert_eq!(
            numeric(&numeric_bytes(0, 0, 2, &[123, 4500])).unwrap(),
            "123.45"
        );
        assert_eq!(numeric(&numeric_bytes(-1, 0, 4, &[1])).unwrap(), "0.0001");
        assert_eq!(
            numeric(&numeric_bytes(-2, 0, 5, &[1000])).unwrap(),
            "0.00001"
        );
        assert_eq!(
            numeric(&numeric_bytes(4, 0x4000, 3, &[123, 4567, 8901, 2345, 6789])).unwrap(),
            "-1234567890123456789.000"
        );
        assert_eq!(numeric(&numeric_bytes(1, 0, 0, &[1])).unwrap(), "10000");
        assert_eq!(numeric(&numeric_bytes(0, 0, 0, &[])).unwrap(), "0");
        assert_eq!(numeric(&numeric_bytes(0, 0xC000, 0, &[])).unwrap(), "NaN");
    }

    #[test]
    fn integers_past_two_to_the_53_become_text() {
        assert_eq!(
            decode(&Type::INT8, Some(&(1i64 << 53).to_be_bytes())),
            Value::Number(9007199254740992.0)
        );
        assert_eq!(
            decode(&Type::INT8, Some(&((1i64 << 53) + 1).to_be_bytes())),
            Value::Text("9007199254740993".into())
        );
        assert_eq!(
            decode(&Type::INT8, Some(&i64::MIN.to_be_bytes())),
            Value::Text(i64::MIN.to_string())
        );
        assert_eq!(
            decode(&Type::FLOAT8, Some(&f64::NAN.to_be_bytes())),
            Value::Text("NaN".into())
        );
        assert_eq!(decode(&Type::BOOL, Some(&[1])), Value::Bool(true));
        assert_eq!(decode(&Type::TEXT, None), Value::Null);
        assert_eq!(
            decode(&Type::MONEY, Some(&(-1234i64).to_be_bytes())),
            Value::Text("-12.34".into())
        );
    }

    #[test]
    fn dates_and_times_are_iso_8601() {
        assert_eq!(
            decode(&Type::DATE, Some(&0i32.to_be_bytes())),
            Value::Text("2000-01-01".into())
        );
        assert_eq!(
            decode(&Type::DATE, Some(&(-730_119i32).to_be_bytes())),
            Value::Text("0001-01-01".into())
        );
        assert_eq!(
            decode(&Type::DATE, Some(&i32::MAX.to_be_bytes())),
            Value::Text("infinity".into())
        );
        let micros: i64 = 9_132 * DAY_MICROS + (13 * 3600 + 5 * 60 + 9) * 1_000_000 + 250_000;
        assert_eq!(
            decode(&Type::TIMESTAMPTZ, Some(&micros.to_be_bytes())),
            Value::Text("2025-01-01T13:05:09.25Z".into())
        );
        assert_eq!(
            decode(&Type::TIMESTAMP, Some(&(-1i64).to_be_bytes())),
            Value::Text("1999-12-31T23:59:59.999999".into())
        );
        let mut tz = (3_600_000_000i64).to_be_bytes().to_vec();
        tz.extend((-19_800i32).to_be_bytes());
        assert_eq!(
            decode(&Type::TIMETZ, Some(&tz)),
            Value::Text("01:00:00+05:30".into())
        );
        let mut iv = (3_723_500_000i64).to_be_bytes().to_vec();
        iv.extend(4i32.to_be_bytes());
        iv.extend(14i32.to_be_bytes());
        assert_eq!(
            decode(&Type::INTERVAL, Some(&iv)),
            Value::Text("P1Y2M4DT1H2M3.5S".into())
        );
    }

    #[test]
    fn uuid_inet_and_json_read_as_text() {
        let bytes: Vec<u8> = (0..16).collect();
        assert_eq!(
            decode(&Type::UUID, Some(&bytes)),
            Value::Text("00010203-0405-0607-0809-0a0b0c0d0e0f".into())
        );
        assert_eq!(
            decode(&Type::INET, Some(&[2, 32, 0, 4, 10, 0, 0, 1])),
            Value::Text("10.0.0.1".into())
        );
        assert_eq!(
            decode(&Type::CIDR, Some(&[2, 8, 1, 4, 10, 0, 0, 0])),
            Value::Text("10.0.0.0/8".into())
        );
        assert_eq!(
            decode(&Type::JSONB, Some(b"\x01{\"a\": 1}")),
            Value::Text("{\"a\": 1}".into())
        );
        assert!(is_json(&Type::JSON) && is_json(&Type::JSONB) && !is_json(&Type::TEXT));
    }

    #[test]
    fn arrays_print_as_their_text_form() {
        let mut raw = Vec::new();
        raw.extend(1i32.to_be_bytes()); // ndim
        raw.extend(1i32.to_be_bytes()); // has null
        raw.extend(25u32.to_be_bytes()); // text
        raw.extend(3i32.to_be_bytes());
        raw.extend(1i32.to_be_bytes());
        for item in [Some("a b"), None, Some("x")] {
            match item {
                Some(s) => {
                    raw.extend((s.len() as i32).to_be_bytes());
                    raw.extend(s.as_bytes());
                }
                None => raw.extend((-1i32).to_be_bytes()),
            }
        }
        assert_eq!(
            decode(&Type::TEXT_ARRAY, Some(&raw)),
            Value::Text("{\"a b\",NULL,x}".into())
        );

        let mut grid = Vec::new();
        grid.extend(2i32.to_be_bytes());
        grid.extend(0i32.to_be_bytes());
        grid.extend(23u32.to_be_bytes());
        for _ in 0..2 {
            grid.extend(2i32.to_be_bytes());
            grid.extend(1i32.to_be_bytes());
        }
        for n in 1..=4i32 {
            grid.extend(4i32.to_be_bytes());
            grid.extend(n.to_be_bytes());
        }
        assert_eq!(
            decode(&Type::INT4_ARRAY, Some(&grid)),
            Value::Text("{{1,2},{3,4}}".into())
        );
    }

    #[test]
    fn bytea_is_cut_binary_and_long_text_is_cut() {
        let (cell, full) = to_cell(decode(&Type::BYTEA, Some(&[0u8; 300])));
        assert!(
            matches!(&cell, Cell::Cut(c) if c.binary && c.full_length == 300 && c.cut.len() == 512)
        );
        assert!(matches!(full, Some(Full::Binary(b)) if b.len() == 300));
        let long = "é".repeat(40_000);
        let (cell, full) = to_cell(Value::Text(long.clone()));
        assert!(
            matches!(&cell, Cell::Cut(c) if !c.binary && c.full_length == 40_000 && c.cut.len() <= TEXT_CUT_BYTES)
        );
        assert!(matches!(full, Some(Full::Text(t)) if t == long));
    }

    #[test]
    fn whole_values_are_never_cut() {
        let bytes = decode(&Type::BYTEA, Some(&[7u8; 300]));
        assert_eq!(to_whole(bytes), FullCell::Binary(vec![7u8; 300]));
        let long = "é".repeat(40_000);
        assert_eq!(to_whole(Value::Text(long.clone())), FullCell::Text(long));
        assert_eq!(
            to_whole(decode(
                &Type::INT8,
                Some(&9_007_199_254_740_993i64.to_be_bytes())
            )),
            FullCell::Text("9007199254740993".into())
        );
        assert_eq!(
            to_whole(decode(&Type::INT4, Some(&42i32.to_be_bytes()))),
            FullCell::Number(42.0)
        );
        assert_eq!(
            to_whole(decode(&Type::BOOL, Some(&[1]))),
            FullCell::Bool(true)
        );
        assert_eq!(to_whole(decode(&Type::TEXT, None)), FullCell::Null);
    }

    #[test]
    fn unknown_binary_falls_back_to_hex() {
        assert_eq!(fallback(&[0, 1, 255]), Value::Text("\\x0001ff".into()));
        assert_eq!(fallback(b"plain"), Value::Text("plain".into()));
    }
}
