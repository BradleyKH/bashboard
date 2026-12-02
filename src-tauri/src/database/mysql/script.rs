//! Splits a MySQL script into statements, and the facts about a statement the engine needs
//! before running it (docs/design/database.md section 3.36).
//!
//! `mysql_async` cannot turn multi-statements off, so a boundary missed here would run two
//! statements as one and report only the last result. The lexing is `classify.rs`'s, the same
//! one the write classifier reads the script by, so what is sent and what was checked agree.

use crate::database::classify::mysql_statement_spans;

/// One statement to send: its text without the terminator, and where it starts in the script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    pub text: String,
    /// UTF-16 code units from the start of the script, as the page's editor counts.
    pub start: usize,
}

/// The statements of a script, split on the current delimiter outside strings, backtick names,
/// and comments. `DELIMITER` lines change the delimiter and are not sent; a statement holding
/// only comments is dropped.
pub fn split(script: &str) -> Vec<Statement> {
    let mut out = Vec::new();
    // Spans are in order, so the UTF-16 length of the script before each is counted incrementally.
    let (mut byte, mut utf16) = (0, 0);
    for (start, end) in mysql_statement_spans(script) {
        utf16 += utf16_len(&script[byte..start]);
        byte = start;
        out.push(Statement {
            text: script[start..end].to_string(),
            start: utf16,
        });
    }
    out
}

/// Where the server's error sits in the script, in UTF-16 code units. MySQL reports a syntax
/// error as "... near '...' at line N" with N counted within the statement as sent: that line's
/// start, or the quoted fragment's place on it when it is found there. `start` is the
/// statement's own start in the script. None for a message without a line.
pub fn error_offset(statement: &str, start: usize, message: &str) -> Option<usize> {
    let (head, line) = message.rsplit_once(" at line ")?;
    let digits = line.trim_end().parse::<usize>().ok()?;
    let line_start = nth_line_start(statement, digits)?;
    let line_text = statement[line_start..]
        .split('\n')
        .next()
        .unwrap_or("")
        .trim_end_matches('\r');
    let within = near_fragment(head)
        .and_then(|fragment| fragment_at(line_text, fragment))
        .unwrap_or(0);
    Some(start + utf16_len(&statement[..line_start + within]))
}

/// The byte where the 1-based line starts, None past the last line.
fn nth_line_start(text: &str, line: usize) -> Option<usize> {
    if line == 0 {
        return None;
    }
    let mut at = 0;
    for _ in 1..line {
        at += text[at..].find('\n')? + 1;
    }
    Some(at)
}

/// The text between `near '` and the quote that ends the message's head.
fn near_fragment(head: &str) -> Option<&str> {
    let head = head.strip_suffix('\'')?;
    let at = head.find("near '")? + "near '".len();
    Some(&head[at..])
}

/// Where the fragment's first line sits on `line`. The server quotes the rest of the statement
/// from the error on, cut at a length limit, so a fragment that ends the line is a suffix of it;
/// a cut one is searched for instead. None for an empty first line, which says nothing.
fn fragment_at(line: &str, fragment: &str) -> Option<usize> {
    let first = fragment.split('\n').next()?.trim_end_matches('\r');
    if first.is_empty() {
        return None;
    }
    if line.ends_with(first) {
        return Some(line.len() - first.len());
    }
    line.find(first)
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(script: &str) -> Vec<String> {
        split(script).into_iter().map(|s| s.text).collect()
    }

    #[test]
    fn splits_statements_and_keeps_a_final_one_without_a_terminator() {
        assert_eq!(
            texts("select 1; select 2;\nselect 3"),
            ["select 1", "select 2", "select 3"]
        );
        assert_eq!(texts("select 1;;  ;\n"), ["select 1"]);
        assert!(texts("").is_empty());
        assert!(texts("  \n ; ").is_empty());
    }

    #[test]
    fn a_semicolon_inside_any_quoting_form_does_not_split() {
        assert_eq!(
            texts("select 'a;b'; select 2"),
            ["select 'a;b'", "select 2"]
        );
        assert_eq!(
            texts("select \"a;b\"; select 2"),
            ["select \"a;b\"", "select 2"]
        );
        assert_eq!(
            texts("select `a;b` from t; select 2"),
            ["select `a;b` from t", "select 2"]
        );
        assert_eq!(
            texts("select `a``;b`; select 2"),
            ["select `a``;b`", "select 2"]
        );
        // A backslash-escaped quote does not close the string, and a doubled one stays inside.
        assert_eq!(
            texts(r"select 'it\'s; here'; select 2"),
            [r"select 'it\'s; here'", "select 2"]
        );
        assert_eq!(
            texts("select 'it''s; here'; select 2"),
            ["select 'it''s; here'", "select 2"]
        );
        assert_eq!(
            texts(r#"select "a\"; b"; select 2"#),
            [r#"select "a\"; b""#, "select 2"]
        );
    }

    #[test]
    fn comments_hide_a_semicolon_and_comment_only_statements_are_dropped() {
        assert_eq!(
            texts("select 1 # a; b\n; select 2"),
            ["select 1 # a; b", "select 2"]
        );
        assert_eq!(
            texts("select 1 -- a; b\n; select 2"),
            ["select 1 -- a; b", "select 2"]
        );
        assert_eq!(
            texts("select 1 /* a; b */; select 2"),
            ["select 1 /* a; b */", "select 2"]
        );
        // `--` needs a space after it; otherwise it is two minus signs, and the `;` ends the statement.
        assert_eq!(texts("select 1--1; select 2"), ["select 1--1", "select 2"]);
        assert_eq!(texts("select 5 -1; select 2"), ["select 5 -1", "select 2"]);
        assert!(texts("-- only a comment\n# and another\n/* and a block */").is_empty());
        assert!(texts("select 1; -- trailing note").len() == 1);
        assert_eq!(
            texts("/* lead */ select 1; /* c */; select 2"),
            ["/* lead */ select 1", "select 2"]
        );
    }

    #[test]
    fn an_executable_comment_keeps_its_closing_marker() {
        let script =
            "select 1 /*!50000 + 1 */; /*!40101 SET @a = 1 */;\n/*!40101 set names utf8 */";
        assert_eq!(
            texts(script),
            [
                "select 1 /*!50000 + 1 */",
                "/*!40101 SET @a = 1 */",
                "/*!40101 set names utf8 */"
            ]
        );
        // An ordinary block comment is not code.
        assert!(texts("/* select 1; */").is_empty());
    }

    #[test]
    fn a_delimiter_line_changes_the_terminator_and_is_not_sent() {
        let script = "select 1;\nDELIMITER $$\nCREATE PROCEDURE p()\nBEGIN\n  select 1;\n  select 2;\nEND$$\ndelimiter ;\nselect 3;";
        assert_eq!(
            texts(script),
            [
                "select 1",
                "CREATE PROCEDURE p()\nBEGIN\n  select 1;\n  select 2;\nEND",
                "select 3"
            ]
        );
        assert_eq!(
            texts("DELIMITER //\r\nselect 1;select 2//\r\nDELIMITER ;\r\nselect 3"),
            ["select 1;select 2", "select 3"]
        );
        // `;` after the change is text, and the old one ends statements again after the reset.
        let after = split("delimiter ;;\nselect 1; select 2;;\ndelimiter ;\nselect 3;");
        assert_eq!(
            after.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
            ["select 1; select 2", "select 3"]
        );
        // A line that is not at the start of a line is SQL, not the command.
        assert_eq!(
            texts("select 1 delimiter //\n; select 2"),
            ["select 1 delimiter //", "select 2"]
        );
    }

    #[test]
    fn starts_count_utf16_units_into_the_script() {
        let script = "select '😀é'; /* ü */ select 2;\n  select 3";
        let all = split(script);
        assert_eq!(all.len(), 3);
        let utf16 = |s: &str| s.encode_utf16().count();
        // The emoji is two units, so the later starts are one more than a character count.
        assert_eq!(all[0].start, 0);
        assert_eq!(all[1].start, utf16("select '😀é'; "));
        assert_eq!(all[1].start, "select '😀é'; ".chars().count() + 1);
        assert_eq!(all[2].start, utf16("select '😀é'; /* ü */ select 2;\n  "));
        assert_eq!(all[2].text, "select 3");
    }

    #[test]
    fn maps_an_error_line_to_the_script() {
        let script = "select '😀';\nselect 1,\n  frm t,\n  2";
        let all = split(script);
        let second = &all[1];
        let utf16 = |s: &str| s.encode_utf16().count();
        let msg = "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '%' at line N";
        let near = |frag: &str, n: usize| msg.replace('%', frag).replace('N', &n.to_string());

        // Line 1 with no usable fragment is the statement's start.
        assert_eq!(
            error_offset(&second.text, second.start, &near("", 1)),
            Some(second.start)
        );
        // A fragment that is the rest of the line lands on the fragment (line 2 is `  frm t,`).
        let line2 = second.start
            + utf16(
                "select 1,
",
            );
        assert_eq!(
            error_offset(
                &second.text,
                second.start,
                &near(
                    "frm t,
  2",
                    2
                )
            ),
            Some(line2 + 2)
        );
        // A cut fragment is searched for.
        assert_eq!(
            error_offset(&second.text, second.start, &near("frm", 2)),
            Some(line2 + 2)
        );
        // A fragment not on the line falls back to the line's start; line 3 is `  2`.
        assert_eq!(
            error_offset(&second.text, second.start, &near("zzz", 3)),
            Some(
                line2
                    + utf16(
                        "  frm t,
"
                    )
            )
        );
        assert_eq!(
            error_offset(&second.text, second.start, &near("2", 3)),
            Some(
                line2
                    + utf16(
                        "  frm t,
"
                    )
                    + 2
            )
        );
        // Line 1 of the first statement, and the fragment inside a non-ASCII line.
        assert_eq!(
            error_offset(&all[0].text, all[0].start, &near("'😀'", 1)),
            Some(utf16("select "))
        );
        // No line, or a line the statement lacks, gives none.
        assert_eq!(
            error_offset(
                &second.text,
                second.start,
                "Unknown column 'x' in 'field list'"
            ),
            None
        );
        assert_eq!(
            error_offset(&second.text, second.start, &near("x", 9)),
            None
        );
        assert_eq!(
            error_offset(&second.text, second.start, &near("x", 0)),
            None
        );
    }
}
