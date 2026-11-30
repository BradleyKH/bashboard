//! Splits a PostgreSQL script into statements, and the facts about a statement the engine needs
//! before running it.

/// One statement's byte range in the script, without its terminating semicolon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

/// Splits on top-level semicolons, skipping those inside quotes, quoted identifiers, dollar
/// quotes, comments (block comments nest), parentheses, and a SQL-standard function body
/// (`BEGIN ATOMIC ... END`). Statements holding only whitespace and comments are dropped, since
/// the server would answer them with nothing.
pub fn split(script: &str) -> Vec<Span> {
    let bytes = script.as_bytes();
    let mut spans = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    // psql's rule: past a statement's first word, `BEGIN` and `CASE` open a block that `END`
    // closes, so the semicolons of a `BEGIN ATOMIC` body stay inside the `CREATE FUNCTION`. The
    // first word is skipped because there `BEGIN` starts a transaction and `END` commits one.
    let mut blocks = 0usize;
    let mut words = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => i = skip_string(bytes, i, escape_string_at(bytes, i)),
            b'"' => i = skip_until(bytes, i + 1, b'"'),
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                i = bytes[i..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(bytes.len(), |p| i + p + 1);
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => i = skip_block_comment(bytes, i),
            b'$' => match dollar_tag(bytes, i) {
                Some(tag) => {
                    let body = i + tag.len();
                    i = find(bytes, body, tag).map_or(bytes.len(), |p| p + tag.len());
                }
                None => i += 1,
            },
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b';' if depth == 0 && blocks == 0 => {
                push(script, &mut spans, start, i);
                start = i + 1;
                words = 0;
                i += 1;
            }
            b if b.is_ascii_alphabetic() || b == b'_' || b >= 0x80 => {
                let word = i;
                while i < bytes.len() && is_word_byte(bytes[i]) {
                    i += 1;
                }
                words += 1;
                let word = &script[word..i];
                if word.eq_ignore_ascii_case("begin") || word.eq_ignore_ascii_case("case") {
                    if words > 1 {
                        blocks += 1;
                    }
                } else if word.eq_ignore_ascii_case("end") {
                    blocks = blocks.saturating_sub(1);
                }
            }
            _ => i += 1,
        }
    }
    push(script, &mut spans, start, bytes.len());
    spans
}

/// An identifier's bytes after its first, as psql's lexer reads them: a `$` inside one (`a$b`)
/// opens no dollar quote.
fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

fn push(script: &str, spans: &mut Vec<Span>, start: usize, end: usize) {
    if !strip_comments(&script[start..end]).is_empty() {
        spans.push(Span { start, end });
    }
}

/// Whether the quote at `i` opens an `E'...'` string, where a backslash escapes the next byte.
fn escape_string_at(bytes: &[u8], i: usize) -> bool {
    i >= 1
        && matches!(bytes[i - 1], b'E' | b'e')
        && (i < 2 || !(bytes[i - 2].is_ascii_alphanumeric() || bytes[i - 2] == b'_'))
}

/// Returns the index after a string opened at `open`. A doubled quote stays inside it.
fn skip_string(bytes: &[u8], open: usize, backslash: bool) -> usize {
    let mut i = open + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if backslash => i += 2,
            b'\'' if bytes.get(i + 1) == Some(&b'\'') => i += 2,
            b'\'' => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

/// Returns the index after the next `close` from `from`, where a doubled `close` is literal.
fn skip_until(bytes: &[u8], from: usize, close: u8) -> usize {
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == close {
            if bytes.get(i + 1) == Some(&close) {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn skip_block_comment(bytes: &[u8], open: usize) -> usize {
    let mut depth = 0;
    let mut i = open;
    while i + 1 < bytes.len() {
        if bytes[i] == b'/' && bytes[i + 1] == b'*' {
            depth += 1;
            i += 2;
        } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
        } else {
            i += 1;
        }
    }
    bytes.len()
}

/// The dollar-quote tag (`$$` or `$name$`) opening at `i`, if one does. `$1` is a parameter,
/// and a `$` inside an identifier (`a$b`) opens nothing.
fn dollar_tag(bytes: &[u8], i: usize) -> Option<&[u8]> {
    if i > 0
        && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] >= 0x80)
    {
        return None;
    }
    let mut j = i + 1;
    while j < bytes.len()
        && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] >= 0x80)
    {
        j += 1;
    }
    if bytes.get(j) != Some(&b'$') || bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    Some(&bytes[i..=j])
}

fn find(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| from + p)
}

/// The statement with its leading whitespace and comments removed.
fn strip_comments(mut sql: &str) -> &str {
    loop {
        sql = sql.trim_start();
        if let Some(rest) = sql.strip_prefix("--") {
            sql = rest.find('\n').map_or("", |i| &rest[i + 1..]);
        } else if sql.starts_with("/*") {
            sql = &sql[skip_block_comment(sql.as_bytes(), 0)..];
        } else {
            return sql;
        }
    }
}

/// The statement's first keyword in upper case, past comments and opening parentheses.
pub fn first_keyword(sql: &str) -> String {
    strip_comments(sql)
        .trim_start_matches(|c: char| c == '(' || c.is_whitespace())
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .to_ascii_uppercase()
}

/// The bare words of a statement in upper case, skipping strings, quoted identifiers, dollar
/// quotes, and comments.
fn words(sql: &str) -> Vec<String> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => i = skip_string(bytes, i, escape_string_at(bytes, i)),
            b'"' => i = skip_until(bytes, i + 1, b'"'),
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                i = bytes[i..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(bytes.len(), |p| i + p + 1);
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => i = skip_block_comment(bytes, i),
            b'$' => match dollar_tag(bytes, i) {
                Some(tag) => {
                    i = find(bytes, i + tag.len(), tag).map_or(bytes.len(), |p| p + tag.len())
                }
                None => i += 1,
            },
            b if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
                {
                    i += 1;
                }
                out.push(sql[start..i].to_ascii_uppercase());
            }
            _ => i += 1,
        }
    }
    out
}

/// Whether a statement's rows can wait in an open cursor for Fetch more. The cursor holds a
/// transaction open until it closes, so a statement that may write (a data-modifying CTE,
/// `EXPLAIN ANALYZE` of an `INSERT`, `SELECT ... FOR UPDATE`) would keep its changes uncommitted
/// or its locks held for as long as the result sits in the grid; those read their first rows and
/// end instead.
pub fn can_hold(sql: &str) -> bool {
    let words = words(sql);
    let Some(first) = words.first() else {
        return false;
    };
    matches!(
        first.as_str(),
        "SELECT" | "VALUES" | "TABLE" | "SHOW" | "EXPLAIN" | "WITH" | "FETCH"
    ) && !words.iter().any(|w| {
        matches!(
            w.as_str(),
            "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "SHARE" | "ANALYZE"
        )
    })
}

/// Whether a statement without result columns changes rows, so its count is worth a message.
pub fn is_dml(sql: &str) -> bool {
    matches!(
        first_keyword(sql).as_str(),
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "COPY" | "WITH"
    )
}

/// The UTF-16 offset in the script of the server's error position: 1-based characters into the
/// statement that starts at byte `start`.
pub fn error_offset(script: &str, start: usize, position: u32) -> Option<usize> {
    let statement = script.get(start..)?;
    let chars = (position as usize).checked_sub(1)?;
    let within: usize = statement.chars().take(chars).map(char::len_utf16).sum();
    Some(utf16_len(&script[..start]) + within)
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(script: &str) -> Vec<&str> {
        split(script)
            .iter()
            .map(|s| &script[s.start..s.end])
            .collect()
    }

    #[test]
    fn splits_on_top_level_semicolons_only() {
        assert_eq!(texts("select 1; select 2"), vec!["select 1", " select 2"]);
        assert_eq!(
            texts("select ';' ; select \"a;b\""),
            vec!["select ';' ", " select \"a;b\""]
        );
        assert_eq!(texts("select 'it''s;'; x"), vec!["select 'it''s;'", " x"]);
        assert_eq!(texts("select E'\\';'; x"), vec!["select E'\\';'", " x"]);
        assert_eq!(
            texts("do $$ begin; end $$; x"),
            vec!["do $$ begin; end $$", " x"]
        );
        assert_eq!(
            texts("select $f$a;$$;b$f$; x"),
            vec!["select $f$a;$$;b$f$", " x"]
        );
        assert_eq!(texts("select $1; x"), vec!["select $1", " x"]);
        assert_eq!(
            texts("select 1 -- a;b\n; x"),
            vec!["select 1 -- a;b\n", " x"]
        );
        assert_eq!(
            texts("select /* a /* ; */ ; */ 1; x"),
            vec!["select /* a /* ; */ ; */ 1", " x"]
        );
        assert_eq!(
            texts("create rule r as on insert to t do (select 1; select 2); x"),
            vec![
                "create rule r as on insert to t do (select 1; select 2)",
                " x"
            ]
        );
    }

    #[test]
    fn keeps_a_begin_atomic_body_in_one_statement() {
        let create = "create function f(a int) returns int language sql\nbegin atomic\n  \
                      select case when a > 0 then 1 else 0 end;\n  insert into t values (a);\nend";
        assert_eq!(texts(&format!("{create}; select f(1)")), vec![create, " select f(1)"]);
        let procedure = "CREATE PROCEDURE p() BEGIN ATOMIC SELECT 1; END";
        assert_eq!(texts(&format!("{procedure};")), vec![procedure]);
        // A transaction's BEGIN and END are first words and open nothing.
        assert_eq!(
            texts("begin; select 1; end; select case when true then 1 end; x"),
            vec!["begin", " select 1", " end", " select case when true then 1 end", " x"]
        );
        assert_eq!(texts("begin transaction; commit"), vec!["begin transaction", " commit"]);
        // Words inside strings, quoted names, and dollar quotes are not keywords.
        assert_eq!(
            texts("select 'begin', \"case\", $$begin$$, a$begin; x"),
            vec!["select 'begin', \"case\", $$begin$$, a$begin", " x"]
        );
    }

    #[test]
    fn drops_empty_and_comment_only_statements() {
        assert_eq!(texts(";; select 1;\n-- done\n"), vec![" select 1"]);
        assert!(split("  /* nothing */ ").is_empty());
    }

    #[test]
    fn reads_the_first_keyword_and_whether_rows_can_wait() {
        assert_eq!(first_keyword("-- c\n /* d */ (select 1)"), "SELECT");
        assert!(can_hold("select * from t"));
        assert!(can_hold("with a as (select 1) select * from a"));
        assert!(can_hold("select 'delete' as \"update\""));
        assert!(!can_hold(
            "with d as (delete from t returning *) select * from d"
        ));
        assert!(!can_hold("insert into t values (1) returning *"));
        assert!(!can_hold("explain analyze select 1"));
        assert!(!can_hold("select * from t for update"));
        assert!(is_dml("update t set a = 1"));
        assert!(!is_dml("create table t (a int)"));
    }

    #[test]
    fn maps_a_character_position_to_a_utf16_offset() {
        let script = "select 1; select é𝄞 + nope";
        let spans = split(script);
        // Position 1 is the statement's first character, its leading space.
        assert_eq!(error_offset(script, spans[1].start, 1), Some(9));
        // "nope" is the 14th character of " select é𝄞 + nope"; 𝄞 is two UTF-16 units.
        assert_eq!(error_offset(script, spans[1].start, 14), Some(9 + 13 + 1));
        assert_eq!(error_offset(script, 0, 0), None);
    }
}
