//! `GO` batches and error positions for the SQL Server engine (docs/design/database.md section
//! 3.36). The split matches `goBatches` in src/sqlDialect.ts, so run-at-cursor and a whole-script
//! run agree on where batches start.

/// One batch of a script: its text without surrounding whitespace, the byte offset where that
/// text starts in the script, and how many times it runs (the number after `GO`, 1 without one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch<'a> {
    pub text: &'a str,
    pub start: usize,
    pub count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Comment,
    Other,
}

#[derive(Debug, Clone, Copy)]
struct Token {
    kind: Kind,
    start: usize,
    end: usize,
}

/// Splits on lines holding only `GO` (any case), an optional count, and an optional `--`
/// comment, as sqlcmd and SSMS read them. Found with a lexer, so a `GO` line inside a string, a
/// bracketed name, or a comment stays where it is. Batches holding only comments are dropped.
pub fn go_batches<'a>(sql: &'a str) -> Vec<Batch<'a>> {
    let mut batches = Vec::new();
    let mut in_batch: Vec<Token> = Vec::new();
    let mut skip_to = 0;
    let push = |in_batch: &mut Vec<Token>, batches: &mut Vec<Batch<'a>>, count: u32| {
        if in_batch.iter().any(|t| t.kind != Kind::Comment) {
            let start = in_batch[0].start;
            let end = in_batch[in_batch.len() - 1].end;
            batches.push(Batch { text: &sql[start..end], start, count });
        }
        in_batch.clear();
    };
    for token in scan(sql) {
        if token.start < skip_to {
            continue;
        }
        if token.kind == Kind::Other && sql[token.start..token.end].eq_ignore_ascii_case("go") {
            let line_start = sql[..token.start].rfind('\n').map_or(0, |i| i + 1);
            if sql[line_start..token.start].trim().is_empty() {
                let line_end = sql[token.end..].find('\n').map_or(sql.len(), |i| token.end + i);
                if let Some(count) = go_count(&sql[token.end..line_end]) {
                    push(&mut in_batch, &mut batches, count);
                    skip_to = line_end;
                    continue;
                }
            }
        }
        in_batch.push(token);
    }
    push(&mut in_batch, &mut batches, 1);
    batches
}

/// The count of a `GO` line from what follows the word, or None when the line holds anything
/// else: `[ \t]*(\d+)?[ \t]*(--...)?\r?`.
fn go_count(rest: &str) -> Option<u32> {
    let rest = rest.strip_suffix('\r').unwrap_or(rest);
    let rest = rest.trim_start_matches([' ', '\t']);
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let (number, rest) = rest.split_at(digits);
    let rest = rest.trim_start_matches([' ', '\t']);
    if !rest.is_empty() && !rest.starts_with("--") {
        return None;
    }
    if rest.contains('\r') {
        return None;
    }
    if number.is_empty() {
        return Some(1);
    }
    // A count too large for u32 runs as many times as u32 allows, which no one waits out anyway.
    Some(number.parse::<u64>().map_or(u32::MAX, |n| n.min(u32::MAX as u64) as u32))
}

/// The SQL Server lexer, reduced to what splitting needs: comments (`--` and nested `/* */`),
/// `'strings'`, `"names"`, and `[names]` (`]]` is a literal `]`) are each one token, a word is
/// one token, and any other character is one. An unterminated quote or comment runs to the end.
fn scan(sql: &str) -> Vec<Token> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let ch = sql[i..].chars().next().unwrap_or(' ');
        let next = bytes.get(i + 1).copied();
        let (kind, end) = if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        } else if ch == '-' && next == Some(b'-') {
            (Kind::Comment, sql[i..].find('\n').map_or(sql.len(), |n| i + n))
        } else if ch == '/' && next == Some(b'*') {
            let mut depth = 1;
            let mut j = i + 2;
            while j < bytes.len() && depth > 0 {
                if bytes[j] == b'*' && bytes.get(j + 1) == Some(&b'/') {
                    depth -= 1;
                    j += 2;
                } else if bytes[j] == b'/' && bytes.get(j + 1) == Some(&b'*') {
                    depth += 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            (Kind::Comment, j.min(bytes.len()))
        } else if ch == '\'' || ch == '"' {
            (Kind::Other, end_of_quoted(bytes, i, ch as u8))
        } else if ch == '[' {
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b']' {
                    if bytes.get(j + 1) == Some(&b']') {
                        j += 2;
                    } else {
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            (Kind::Other, (j + 1).min(bytes.len()))
        } else if ch.is_ascii_alphanumeric() || ch == '_' {
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'$') {
                j += 1;
            }
            (Kind::Other, j)
        } else {
            (Kind::Other, i + ch.len_utf8())
        };
        out.push(Token { kind, start: i, end });
        i = end;
    }
    out
}

/// The byte just past the quote that closes the one at `from`; a doubled quote is an escape.
fn end_of_quoted(bytes: &[u8], from: usize, quote: u8) -> usize {
    let mut j = from + 1;
    while j < bytes.len() {
        if bytes[j] == quote {
            if bytes.get(j + 1) == Some(&quote) {
                j += 2;
            } else {
                return j + 1;
            }
        } else {
            j += 1;
        }
    }
    bytes.len()
}

/// Where an error the server reports on `line` (1-based, counted within the batch as sent) sits
/// in the whole script, in UTF-16 code units: the line's first non-blank character, so the
/// editor's underline lands on a word rather than on indentation. None for a line the batch
/// does not have.
pub fn line_offset(script: &str, batch: &Batch<'_>, line: u32) -> Option<usize> {
    let mut at = 0;
    for _ in 1..line.max(1) {
        at += batch.text[at..].find('\n')? + 1;
    }
    if line == 0 {
        return None;
    }
    let rest = &batch.text[at..];
    let blank = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    let byte = batch.start + at + if rest[blank..].starts_with(['\r', '\n']) { 0 } else { blank };
    Some(script[..byte].encode_utf16().count())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(sql: &str) -> Vec<(&str, u32)> {
        go_batches(sql).into_iter().map(|b| (b.text, b.count)).collect()
    }

    #[test]
    fn splits_on_go_lines_with_counts_and_comments() {
        let sql = "SELECT 1\nGO\nselect 2;\n  go 3  -- thrice\r\nSELECT 3\nGo";
        assert_eq!(texts(sql), vec![("SELECT 1", 1), ("select 2;", 3), ("SELECT 3", 1)]);
        let batches = go_batches(sql);
        assert_eq!(&sql[batches[1].start..batches[1].start + 9], "select 2;");
    }

    #[test]
    fn go_inside_strings_comments_and_names_does_not_split() {
        let sql = "SELECT 'a\nGO\nb'\n/* x\nGO\n /* nested */\nGO\n*/ SELECT [x\nGO\n]]]\n-- GO\nSELECT 1";
        assert_eq!(go_batches(sql).len(), 1);
    }

    #[test]
    fn a_go_line_holds_nothing_else() {
        assert_eq!(texts("SELECT 1\nGO;\nSELECT 2").len(), 1);
        assert_eq!(texts("SELECT 1 GO\nSELECT 2").len(), 1);
        assert_eq!(texts("SELECT 1\nGO 2 x\nSELECT 2").len(), 1);
        assert_eq!(texts("SELECT 1\nGOTO x"), vec![("SELECT 1\nGOTO x", 1)]);
    }

    #[test]
    fn empty_and_comment_only_batches_are_dropped() {
        assert_eq!(texts("GO\n-- only a comment\nGO\n\nGO 2\nSELECT 1\nGO\n"), vec![("SELECT 1", 1)]);
        assert!(go_batches("  \n").is_empty());
    }

    #[test]
    fn maps_a_batch_line_to_the_script_offset_in_utf16() {
        let sql = "SELECT 'é'\nGO\n  SELECT 1\n    SELECT 😀 FROM\n\tx";
        let batches = go_batches(sql);
        let second = &batches[1];
        assert_eq!(second.text, "SELECT 1\n    SELECT 😀 FROM\n\tx");
        let utf16 = |s: &str| s.encode_utf16().count();
        // Line 1 is where the batch text starts, after the indentation the trim removed.
        assert_eq!(line_offset(sql, second, 1), Some(utf16("SELECT 'é'\nGO\n  ")));
        assert_eq!(line_offset(sql, second, 2), Some(utf16("SELECT 'é'\nGO\n  SELECT 1\n    ")));
        assert_eq!(line_offset(sql, second, 3), Some(utf16("SELECT 'é'\nGO\n  SELECT 1\n    SELECT 😀 FROM\n\t")));
        assert_eq!(line_offset(sql, second, 4), None);
        assert_eq!(line_offset(sql, second, 0), None);
    }

    #[test]
    fn a_blank_line_maps_to_its_start() {
        let sql = "SELECT 1\n   \nSELECT 2";
        let batch = &go_batches(sql)[0];
        assert_eq!(line_offset(sql, batch, 2), Some(9));
    }
}
