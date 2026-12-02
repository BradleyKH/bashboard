//! The write classifier on the core's side, for `bb db query` (docs/design/database.md section
//! 4.33): a port of `classify` in src/writeClassifier.ts and the lexing and splitting it uses
//! from src/sqlDialect.ts, so the page and the core count the same statements as writes. Like the
//! page's, it is a seatbelt that reads each statement's first keyword, not a parser. Offsets here
//! are bytes into the script, where the page's are UTF-16 code units.
//!
//! MySQL and MariaDB are lexed as the server does: `#` and `-- ` comments, backslash escapes in
//! `'` and `"` strings, backtick names, `/*! ... */` executable comments read as code, and
//! `DELIMITER` lines that change the terminator. `scan_sql` and `split_statements` hold all of
//! that, so a later script splitter can use their spans as they are.

use super::Engine;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Sqlite,
    Postgres,
    Sqlserver,
    Mysql,
}

fn dialect_for(engine: Engine) -> Dialect {
    match engine {
        Engine::Postgres => Dialect::Postgres,
        Engine::Sqlserver => Dialect::Sqlserver,
        Engine::Mysql => Dialect::Mysql,
        Engine::Sqlite => Dialect::Sqlite,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedStatement {
    /// The first keyword after comments and a leading CTE list, upper-cased; empty if none.
    /// When that main statement only reads but a CTE body writes (`WITH x AS (DELETE ...)
    /// SELECT`), it is that body's keyword instead, and `has_where` is the body's.
    pub keyword: String,
    pub text: String,
    /// Where `text` starts in the script, in bytes.
    pub start: usize,
    /// A `WHERE` outside any parentheses.
    pub has_where: bool,
    /// A `SELECT` with a top-level `INTO`, which creates a table.
    pub select_into: bool,
    /// A MySQL statement that can lift the session's read-only mode: a `SET` of
    /// `transaction_read_only` or `tx_read_only`, a `SET [scope] TRANSACTION`, or `START
    /// TRANSACTION READ WRITE`. Counts as a write, like Postgres's `set_config` does for agents.
    pub session_control: bool,
}

const WRITES: &[&str] = &[
    "INSERT", "UPDATE", "DELETE", "MERGE", "REPLACE", "UPSERT", "CREATE", "ALTER", "DROP",
    "TRUNCATE", "RENAME", "COMMENT", "GRANT", "REVOKE", "DENY", "EXEC", "EXECUTE", "CALL", "DO",
    "COPY", "BULK", "VACUUM", "REINDEX", "CLUSTER", "REFRESH", "ATTACH", "DETACH",
];
// MySQL's writes beyond that list.
const MYSQL_WRITES: &[&str] = &["LOAD", "HANDLER", "LOCK"];
const CTE_BODY: &[&str] = &["SELECT", "INSERT", "UPDATE", "DELETE", "MERGE", "VALUES"];
// The keywords that make a CTE body data-modifying (Postgres runs them even when the main
// statement only selects from the result).
const CTE_WRITES: &[&str] = &["INSERT", "UPDATE", "DELETE", "MERGE"];

/// Whether the statement writes, by the page's rule (`isWrite` in writeClassifier.ts).
fn is_write(statement: &ClassifiedStatement, dialect: Dialect) -> bool {
    let keyword = statement.keyword.as_str();
    WRITES.contains(&keyword)
        || statement.select_into
        || statement.session_control
        || (dialect == Dialect::Mysql && MYSQL_WRITES.contains(&keyword))
}

/// Whether any statement of the script writes.
pub fn has_write(sql: &str, engine: Engine) -> bool {
    let dialect = dialect_for(engine);
    classify(sql, engine).iter().any(|s| is_write(s, dialect))
}

/// The byte range of each MySQL statement of the script that holds code, for the engine to send:
/// from the statement's first token (a leading comment counts) to the end of its last, so the
/// terminator and `DELIMITER` lines are left out and a `/*! ... */` keeps its closing `*/`.
pub(crate) fn mysql_statement_spans(sql: &str) -> Vec<(usize, usize)> {
    split_statements(sql, Dialect::Mysql)
        .into_iter()
        .map(|span| (span.start, span.end))
        .collect()
}

/// Each statement of the script with its first keyword and shape.
pub fn classify(sql: &str, engine: Engine) -> Vec<ClassifiedStatement> {
    let dialect = dialect_for(engine);
    let mut out = Vec::new();
    if dialect != Dialect::Sqlserver {
        for span in split_statements(sql, dialect) {
            out.push(classify_span(
                sql,
                &span.tokens,
                span.start,
                span.end,
                0,
                dialect,
            ));
        }
        return out;
    }
    for (text, offset) in go_batches(sql) {
        for span in split_statements(text, Dialect::Sqlserver) {
            for tokens in split_at_write_keywords(text, span.tokens) {
                let (start, end) = (tokens[0].start, tokens[tokens.len() - 1].end);
                out.push(classify_span(text, &tokens, start, end, offset, dialect));
            }
        }
    }
    out
}

fn depth_step(sql: &str, t: &Token, depth: &mut usize) {
    if t.kind == Kind::Punct {
        match sql.as_bytes()[t.start] {
            b'(' => *depth += 1,
            b')' => *depth = depth.saturating_sub(1),
            _ => {}
        }
    }
}

/// Where `WITH name AS (...), ...` ends: the first top-level body keyword.
fn body_index(sql: &str, tokens: &[Token]) -> usize {
    let mut depth = 0;
    for (i, t) in tokens.iter().enumerate().skip(1) {
        depth_step(sql, t, &mut depth);
        if depth == 0 && t.kind == Kind::Word && CTE_BODY.contains(&t.word.as_str()) {
            return i;
        }
    }
    0
}

fn is_open(sql: &str, t: &Token) -> bool {
    t.kind == Kind::Punct && sql.as_bytes()[t.start] == b'('
}

/// A top-level WHERE from `from` (a statement's first token, or a CTE body's open parenthesis)
/// to where it closes.
fn where_at(sql: &str, tokens: &[Token], from: usize) -> bool {
    let nested = tokens.get(from).is_some_and(|t| is_open(sql, t));
    let mut depth = 0;
    for t in tokens.iter().skip(from) {
        depth_step(sql, t, &mut depth);
        if nested && depth == 0 {
            return false;
        }
        if depth == usize::from(nested) && t.is_word("WHERE") {
            return true;
        }
    }
    false
}

/// The data-modifying CTE bodies before `end`, each as its keyword and open parenthesis: each
/// `(` after AS, MATERIALIZED, or NOT MATERIALIZED whose first word writes, at any depth, so a
/// CTE list nested in a CTE counts too.
fn cte_writes(sql: &str, tokens: &[Token], end: usize) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    for i in 1..end.saturating_sub(1) {
        let (prev, t, next) = (&tokens[i - 1], &tokens[i], &tokens[i + 1]);
        if is_open(sql, t)
            && (prev.is_word("AS") || prev.is_word("MATERIALIZED"))
            && next.kind == Kind::Word
            && CTE_WRITES.contains(&next.word.as_str())
        {
            out.push((next.word.clone(), i));
        }
    }
    out
}

fn classify_span(
    sql: &str,
    tokens: &[Token],
    start: usize,
    end: usize,
    offset: usize,
    dialect: Dialect,
) -> ClassifiedStatement {
    let with_list = tokens.first().is_some_and(|t| t.is_word("WITH"));
    let at = if with_list {
        body_index(sql, tokens)
    } else {
        0
    };
    let mut keyword = match tokens.get(at) {
        Some(t) if t.kind == Kind::Word => t.word.clone(),
        _ => String::new(),
    };
    let mut depth = 0;
    let mut select_into = false;
    for t in &tokens[at.min(tokens.len())..] {
        depth_step(sql, t, &mut depth);
        if depth == 0 && t.is_word("INTO") && keyword == "SELECT" {
            select_into = true;
        }
    }
    let mysql = dialect == Dialect::Mysql;
    // A file target writes at any depth, as in `(SELECT ... INTO OUTFILE 'f')`.
    if mysql
        && tokens
            .windows(2)
            .any(|w| w[0].is_word("INTO") && (w[1].is_word("OUTFILE") || w[1].is_word("DUMPFILE")))
    {
        select_into = true;
    }
    let session_control = mysql && is_session_control(sql, tokens, &keyword);
    let mut has_where = where_at(sql, tokens, at);
    if with_list && !WRITES.contains(&keyword.as_str()) && !select_into {
        // A read over a CTE that writes reports the CTE's write, preferring an unfiltered UPDATE
        // or DELETE so the no-WHERE confirmation still fires.
        let scan_end = if at == 0 { tokens.len() } else { at };
        let bodies: Vec<(String, bool)> = cte_writes(sql, tokens, scan_end)
            .into_iter()
            .map(|(k, open)| (k, where_at(sql, tokens, open)))
            .collect();
        let pick = bodies
            .iter()
            .find(|(k, w)| (k == "UPDATE" || k == "DELETE") && !w)
            .or(bodies.first());
        if let Some((k, w)) = pick {
            keyword = k.clone();
            has_where = *w;
        }
    }
    ClassifiedStatement {
        keyword,
        text: sql[start..end].to_string(),
        start: start + offset,
        has_where,
        select_into,
        session_control,
    }
}

const SET_SCOPES: &[&str] = &["GLOBAL", "SESSION", "LOCAL", "PERSIST", "PERSIST_ONLY"];
const READ_ONLY_VARS: &[&str] = &["TRANSACTION_READ_ONLY", "TX_READ_ONLY"];

/// Whether a MySQL statement can switch off the read-only session mode set at connect. A `SET`
/// naming either variable in any form (`@@session.tx_read_only`, a backticked name, one of
/// several assignments) counts, and so does any `SET [scope] TRANSACTION`, which includes `READ
/// WRITE` for the next or every transaction. Isolation-level changes are refused with them, since
/// telling the two apart is not worth a mistake.
fn is_session_control(sql: &str, tokens: &[Token], keyword: &str) -> bool {
    let names_read_only = |t: &Token| {
        let name = match t.kind {
            Kind::Word => t.word.clone(),
            Kind::Ident => sql[t.start..t.end].trim_matches('`').to_ascii_uppercase(),
            _ => return false,
        };
        READ_ONLY_VARS.contains(&name.as_str())
    };
    match keyword {
        "SET" => tokens.iter().enumerate().any(|(i, t)| {
            names_read_only(t)
                || (t.is_word("TRANSACTION")
                    && i > 0
                    && (tokens[i - 1].is_word("SET")
                        || (tokens[i - 1].kind == Kind::Word
                            && SET_SCOPES.contains(&tokens[i - 1].word.as_str()))
                        || (tokens[i - 1].kind == Kind::Punct
                            && sql.as_bytes()[tokens[i - 1].start] == b',')))
        }),
        "START" => tokens
            .windows(2)
            .any(|w| w[0].is_word("READ") && w[1].is_word("WRITE")),
        _ => false,
    }
}

// ---- T-SQL statements without semicolons ---------------------------------------------------

// A write keyword at the top level starts a new statement unless the word before it shows it is
// part of a clause (`ON DELETE`, `THEN INSERT`, `GRANT INSERT, UPDATE`), it is inside a
// procedure, function, trigger, or view definition, or it is an `ALTER ... DROP`.
const TSQL_STARTS: &[&str] = &[
    "INSERT", "UPDATE", "DELETE", "MERGE", "DROP", "TRUNCATE", "ALTER", "CREATE", "GRANT",
    "REVOKE", "DENY", "EXEC", "EXECUTE", "BULK",
];
const CLAUSE_PREV: &[&str] = &[
    "ON", "FOR", "THEN", "AFTER", "OF", "WITH", "GRANT", "REVOKE", "DENY",
];
const DEFINITIONS: &[&str] = &["PROC", "PROCEDURE", "FUNCTION", "TRIGGER", "VIEW"];

fn split_at_write_keywords(sql: &str, tokens: Vec<Token>) -> Vec<Vec<Token>> {
    let mut parts = Vec::new();
    let mut cur: Vec<Token> = Vec::new();
    let mut depth = 0;
    let mut cte_open = false;
    for t in tokens {
        depth_step(sql, &t, &mut depth);
        if !cur.is_empty() && depth == 0 && t.kind == Kind::Word {
            let word = t.word.as_str();
            let first = cur[0].word.as_str();
            let prev = &cur[cur.len() - 1];
            if cte_open && CTE_BODY.contains(&word) {
                cte_open = false;
            } else if TSQL_STARTS.contains(&word) {
                let after_clause = if prev.kind == Kind::Word {
                    CLAUSE_PREV.contains(&prev.word.as_str())
                } else {
                    sql.as_bytes()[prev.start] == b','
                };
                let in_definition =
                    (first == "CREATE" || first == "ALTER")
                        && cur.iter().skip(1).take(3).any(|x| {
                            x.kind == Kind::Word && DEFINITIONS.contains(&x.word.as_str())
                        });
                let in_alter = first == "ALTER" && (word == "DROP" || word == "ALTER");
                if !after_clause && !in_definition && !in_alter {
                    parts.push(std::mem::take(&mut cur));
                    cte_open = false;
                }
            }
        }
        if cur.is_empty() {
            cte_open = t.is_word("WITH");
        }
        cur.push(t);
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

// ---- Lexer ---------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Word,
    Str,
    Ident,
    Comment,
    Punct,
    /// A MySQL statement terminator, whatever `DELIMITER` has set (`;` to begin with).
    Delim,
    /// A MySQL `DELIMITER` line, a client command rather than SQL.
    Directive,
}

#[derive(Debug, Clone)]
struct Token {
    kind: Kind,
    start: usize,
    end: usize,
    /// Upper-cased text of a word; empty for other kinds.
    word: String,
}

impl Token {
    fn new(kind: Kind, start: usize, end: usize) -> Self {
        Token {
            kind,
            start,
            end,
            word: String::new(),
        }
    }

    fn is_word(&self, w: &str) -> bool {
        self.kind == Kind::Word && self.word == w
    }
}

fn is_word_start(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_word_part(b: u8) -> bool {
    is_word_start(b) || b == b'$'
}

/// The index just past the quote that closes the one at `from`; a doubled quote is an escape.
fn end_of_quoted(sql: &[u8], from: usize, quote: u8, backslash: bool) -> usize {
    let mut j = from + 1;
    while j < sql.len() {
        if backslash && sql[j] == b'\\' {
            j += 2;
        } else if sql[j] == quote {
            if sql.get(j + 1) == Some(&quote) {
                j += 2;
            } else {
                return j + 1;
            }
        } else {
            j += 1;
        }
    }
    sql.len()
}

/// The end of a `$tag$...$tag$` quote starting at `i`, or None when no tag opens there. A tag
/// cannot start with a digit, which keeps the `$1` parameter marker from opening a quote.
fn dollar_quote_at(sql: &str, i: usize) -> Option<usize> {
    for (k, c) in sql[i + 1..].char_indices() {
        if c == '$' {
            let open = &sql[i..i + k + 2];
            let after = i + open.len();
            return Some(
                sql[after..]
                    .find(open)
                    .map_or(sql.len(), |p| after + p + open.len()),
            );
        }
        let ok = c == '_'
            || c as u32 >= 0x80
            || if k == 0 {
                c.is_ascii_alphabetic()
            } else {
                c.is_ascii_alphanumeric()
            };
        if !ok {
            return None;
        }
    }
    None
}

/// A `DELIMITER` line whose word spans `from..to`: where the line ends and the new terminator.
/// The client takes the first word after the command and refuses one holding a backslash; it
/// only reads the command at the start of a line.
fn delimiter_line(sql: &str, from: usize, to: usize) -> Option<(usize, Vec<u8>)> {
    if !sql[from..to].eq_ignore_ascii_case("delimiter") {
        return None;
    }
    let line_start = sql[..from].rfind('\n').map_or(0, |p| p + 1);
    if !sql[line_start..from].trim().is_empty() {
        return None;
    }
    let line_end = sql[to..].find('\n').map_or(sql.len(), |p| to + p);
    let rest = &sql[to..line_end];
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let arg = rest.split_whitespace().next()?;
    (!arg.contains('\\')).then(|| (line_end, arg.as_bytes().to_vec()))
}

fn scan_sql(sql: &str, dialect: Dialect) -> Vec<Token> {
    let b = sql.as_bytes();
    let mut out = Vec::new();
    let mysql = dialect == Dialect::Mysql;
    let nested = !matches!(dialect, Dialect::Sqlite | Dialect::Mysql);
    let mut delimiter: Vec<u8> = b";".to_vec();
    // Inside a `/*! ... */` comment, whose text the server runs.
    let mut executable = false;
    let mut i = 0;
    while i < b.len() {
        let ch = b[i];
        let next = b.get(i + 1).copied();
        let c = sql[i..].chars().next().unwrap_or('\0');
        if c.is_whitespace() {
            i += c.len_utf8();
        } else if mysql && executable && ch == b'*' && next == Some(b'/') {
            executable = false;
            out.push(Token::new(Kind::Comment, i, i + 2));
            i += 2;
        } else if mysql && b[i..].starts_with(&delimiter) {
            // Checked before comments, as the mysql client does.
            let end = i + delimiter.len();
            out.push(Token::new(Kind::Delim, i, end));
            i = end;
        } else if (ch == b'-'
            && next == Some(b'-')
            && (!mysql
                || b.get(i + 2)
                    .is_none_or(|c| c.is_ascii_whitespace() || c.is_ascii_control())))
            || (mysql && ch == b'#')
        {
            let end = sql[i..].find('\n').map_or(b.len(), |p| i + p);
            out.push(Token::new(Kind::Comment, i, end));
            i = end;
        } else if mysql
            && ch == b'/'
            && next == Some(b'*')
            && (b.get(i + 2) == Some(&b'!') || b[i + 2..].starts_with(b"M!"))
        {
            // The marker and an optional version number are dropped; the rest is code.
            let mut j = i + if b[i + 2] == b'!' { 3 } else { 4 };
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            executable = true;
            out.push(Token::new(Kind::Comment, i, j));
            i = j;
        } else if ch == b'/' && next == Some(b'*') {
            let mut depth = 1;
            let mut j = i + 2;
            while j < b.len() && depth > 0 {
                if b[j] == b'*' && b.get(j + 1) == Some(&b'/') {
                    depth -= 1;
                    j += 2;
                } else if nested && b[j] == b'/' && b.get(j + 1) == Some(&b'*') {
                    depth += 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            let end = j.min(b.len());
            out.push(Token::new(Kind::Comment, i, end));
            i = end;
        } else if ch == b'\'' || (mysql && ch == b'"') {
            // MySQL strings take backslash escapes (unless NO_BACKSLASH_ESCAPES, which this
            // seatbelt does not model), and `"` quotes a string rather than a name.
            let end = end_of_quoted(b, i, ch, mysql);
            out.push(Token::new(Kind::Str, i, end));
            i = end;
        } else if ch == b'"' || (ch == b'`' && matches!(dialect, Dialect::Sqlite | Dialect::Mysql))
        {
            let end = end_of_quoted(b, i, ch, false);
            out.push(Token::new(Kind::Ident, i, end));
            i = end;
        } else if ch == b'[' && !matches!(dialect, Dialect::Postgres | Dialect::Mysql) {
            let mut j = i + 1;
            while j < b.len() {
                if b[j] == b']' {
                    if dialect == Dialect::Sqlserver && b.get(j + 1) == Some(&b']') {
                        j += 2;
                    } else {
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            let end = (j + 1).min(b.len());
            out.push(Token::new(Kind::Ident, i, end));
            i = end;
        } else if let Some(end) = (ch == b'$' && dialect == Dialect::Postgres)
            .then(|| dollar_quote_at(sql, i))
            .flatten()
        {
            out.push(Token::new(Kind::Str, i, end));
            i = end;
        } else if is_word_start(ch) {
            let mut j = i + 1;
            // A MySQL word ends where the delimiter starts, so `END$$` is `END` and a `$$`, not
            // one word that swallows the terminator (`$` is a word character).
            while j < b.len() && is_word_part(b[j]) && !(mysql && b[j..].starts_with(&delimiter)) {
                j += 1;
            }
            if let Some((end, arg)) = mysql.then(|| delimiter_line(sql, i, j)).flatten() {
                delimiter = arg;
                out.push(Token::new(Kind::Directive, i, end));
                i = end;
            } else if dialect == Dialect::Postgres
                && j - i == 1
                && (ch == b'e' || ch == b'E')
                && b.get(j) == Some(&b'\'')
            {
                let end = end_of_quoted(b, j, b'\'', true);
                out.push(Token::new(Kind::Str, i, end));
                i = end;
            } else {
                out.push(Token {
                    kind: Kind::Word,
                    start: i,
                    end: j,
                    word: sql[i..j].to_ascii_uppercase(),
                });
                i = j;
            }
        } else {
            let end = i + c.len_utf8();
            out.push(Token::new(Kind::Punct, i, end));
            i = end;
        }
    }
    // An escape or quote skip can step past the end, or into a character; clamp to a boundary.
    for t in &mut out {
        t.end = t.end.min(b.len());
        while !sql.is_char_boundary(t.end) {
            t.end += 1;
        }
    }
    out
}

// ---- Statement splitting -------------------------------------------------------------------

struct Span {
    start: usize,
    end: usize,
    /// The statement's tokens apart from comments.
    tokens: Vec<Token>,
}

/// The `;`-separated statements that hold code. A SQLite trigger body between BEGIN and its
/// closing END stays in one statement.
fn split_statements(sql: &str, dialect: Dialect) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut first: Option<usize> = None;
    let mut last = 0;
    let mut code: Vec<Token> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut in_trigger_body = false;
    let mut case_depth = 0;

    let is_trigger = |words: &[String]| {
        words.first().map(String::as_str) == Some("CREATE")
            && (words.get(1).map(String::as_str) == Some("TRIGGER")
                || (matches!(
                    words.get(1).map(String::as_str),
                    Some("TEMP") | Some("TEMPORARY")
                ) && words.get(2).map(String::as_str) == Some("TRIGGER")))
    };

    let scanned = scan_sql(sql, dialect);
    let n = scanned.len();
    for (idx, t) in scanned.into_iter().enumerate() {
        // A MySQL script's terminators are `Delim` tokens, so a `;` inside a procedure body
        // under another delimiter is ordinary text.
        let is_semi = t.kind == Kind::Delim
            || (t.kind == Kind::Punct
                && dialect != Dialect::Mysql
                && sql.as_bytes()[t.start] == b';');
        let is_directive = t.kind == Kind::Directive;
        if !is_directive && !(is_semi && !in_trigger_body) {
            if first.is_none() {
                first = Some(t.start);
            }
            last = t.end;
            if t.kind != Kind::Comment {
                if t.kind == Kind::Word {
                    if words.len() < 4 {
                        words.push(t.word.clone());
                    }
                    if dialect == Dialect::Sqlite {
                        if t.word == "BEGIN" && !in_trigger_body && is_trigger(&words) {
                            in_trigger_body = true;
                        } else if in_trigger_body && t.word == "CASE" {
                            case_depth += 1;
                        } else if in_trigger_body && t.word == "END" {
                            if case_depth > 0 {
                                case_depth -= 1;
                            } else {
                                in_trigger_body = false;
                            }
                        }
                    }
                }
                code.push(t);
            }
        }
        // A `DELIMITER` line ends any statement pending before it, so it cannot glue two scripts
        // into one statement the classifier would read by its first keyword alone.
        if is_directive || (is_semi && !in_trigger_body) || idx + 1 == n {
            if !code.is_empty() {
                spans.push(Span {
                    start: first.unwrap_or(0),
                    end: last,
                    tokens: std::mem::take(&mut code),
                });
            }
            first = None;
            code.clear();
            words.clear();
            in_trigger_body = false;
            case_depth = 0;
        }
    }
    spans
}

// ---- GO batches ----------------------------------------------------------------------------

/// Whether the rest of a `GO` line is only an optional count and an optional `--` comment, as
/// sqlcmd and SSMS read it.
fn go_rest_ok(rest: &str) -> bool {
    let rest = rest.strip_suffix('\r').unwrap_or(rest);
    let rest = rest.trim_start_matches([' ', '\t']);
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    let rest = rest.trim_start_matches([' ', '\t']);
    rest.is_empty() || (rest.starts_with("--") && !rest.contains(['\r', '\n']))
}

fn push_batch<'a>(sql: &'a str, in_batch: &mut Vec<Token>, batches: &mut Vec<(&'a str, usize)>) {
    if in_batch.iter().any(|t| t.kind != Kind::Comment) {
        let start = in_batch[0].start;
        let end = in_batch[in_batch.len() - 1].end;
        batches.push((&sql[start..end], start));
    }
    in_batch.clear();
}

/// The batches of a SQL Server script, split on lines holding only `GO`, each as its trimmed
/// text and where it starts in the script. Batches with nothing but comments are dropped.
fn go_batches(sql: &str) -> Vec<(&str, usize)> {
    let mut batches = Vec::new();
    let mut skip_to = 0;
    let mut in_batch: Vec<Token> = Vec::new();
    for t in scan_sql(sql, Dialect::Sqlserver) {
        if t.start < skip_to {
            continue;
        }
        if t.is_word("GO") {
            let line_start = sql[..t.start].rfind('\n').map_or(0, |p| p + 1);
            if sql[line_start..t.start].trim().is_empty() {
                let line_end = sql[t.end..].find('\n').map_or(sql.len(), |p| t.end + p);
                if go_rest_ok(&sql[t.end..line_end]) {
                    push_batch(sql, &mut in_batch, &mut batches);
                    skip_to = line_end;
                    continue;
                }
            }
        }
        in_batch.push(t);
    }
    push_batch(sql, &mut in_batch, &mut batches);
    batches
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keywords(sql: &str, engine: Engine) -> Vec<String> {
        classify(sql, engine)
            .into_iter()
            .map(|s| s.keyword)
            .collect()
    }

    fn pg(sql: &str) -> Vec<String> {
        keywords(sql, Engine::Postgres)
    }

    fn ms(sql: &str) -> Vec<String> {
        keywords(sql, Engine::Sqlserver)
    }

    #[test]
    fn reads_the_first_keyword_past_comments() {
        let sql = "-- note\nselect 1;\n/* x */ Delete from t where a = 1; update t set a = 1";
        assert_eq!(pg(sql), ["SELECT", "DELETE", "UPDATE"]);
    }

    #[test]
    fn skips_a_leading_cte_list() {
        assert_eq!(
            pg(
                "with a as (select 1), b(x) as (select 2) delete from t where id in (select x from b)"
            ),
            ["DELETE"]
        );
        assert_eq!(
            pg("WITH RECURSIVE r AS (SELECT 1 UNION ALL SELECT n + 1 FROM r) SELECT * FROM r"),
            ["SELECT"]
        );
        assert_eq!(
            pg(
                "with x as materialized (update t set a = 1 returning *) insert into u select * from x"
            ),
            ["INSERT"]
        );
    }

    #[test]
    fn reports_a_write_in_a_cte_body_when_the_main_statement_only_reads() {
        assert_eq!(
            pg("WITH x AS (DELETE FROM t RETURNING *) SELECT * FROM x"),
            ["DELETE"]
        );
        assert_eq!(
            pg("with x as materialized (delete from t returning *) select 1"),
            ["DELETE"]
        );
        assert_eq!(
            pg("with x as not materialized (insert into t values (1) returning *) select 1"),
            ["INSERT"]
        );
        assert_eq!(
            pg("with a as (select 1), b as (update t set a = 1 returning *) select * from b"),
            ["UPDATE"]
        );
        assert_eq!(
            pg("with x as (merge into t using s on true when matched then delete) select 1"),
            ["MERGE"]
        );
        assert_eq!(
            pg("with a as (with b as (delete from t returning *) select * from b) select * from a"),
            ["DELETE"]
        );
        assert_eq!(
            pg("with x as (delete from t returning *) table x"),
            ["DELETE"]
        );
        // A column list is not a body, and a write main statement keeps its own keyword.
        assert_eq!(
            pg("with b(delete) as (select 1) select * from b"),
            ["SELECT"]
        );
        assert_eq!(
            pg("with x as (select 'delete') select * from x"),
            ["SELECT"]
        );
    }

    #[test]
    fn takes_a_cte_bodys_where_preferring_an_unfiltered_update_or_delete() {
        let shape = |sql: &str| {
            let s = &classify(sql, Engine::Postgres)[0];
            (s.keyword.clone(), s.has_where)
        };
        assert_eq!(
            shape("with x as (delete from t where id = 1 returning *) select * from x where true"),
            ("DELETE".into(), true)
        );
        assert_eq!(
            shape("with x as (delete from t returning *) select * from x where true"),
            ("DELETE".into(), false)
        );
        assert_eq!(
            shape(
                "with x as (insert into u values (1) returning *), y as (delete from t using (select 1 where true) s) select 1"
            ),
            ("DELETE".into(), false)
        );
        assert!(has_write(
            "with x as (delete from t where id = 1 returning *) select * from x",
            Engine::Postgres
        ));
    }

    #[test]
    fn not_fooled_by_strings_quoted_names_or_dollar_quotes() {
        assert_eq!(pg("select 'delete from t; drop table t'"), ["SELECT"]);
        assert_eq!(pg("select 1 as \"drop\"; select 2"), ["SELECT", "SELECT"]);
        assert_eq!(
            pg("do $$ begin delete from t; end $$; select 1"),
            ["DO", "SELECT"]
        );
        assert_eq!(
            pg("do $fn$ begin delete from t; end $fn$; select $1"),
            ["DO", "SELECT"]
        );
        assert_eq!(
            pg("select e'it\\'s; drop' ; select 2"),
            ["SELECT", "SELECT"]
        );
    }

    #[test]
    fn finds_a_top_level_where_only() {
        let s = classify(
            "delete from t where a = 1; delete from t where id in (select id from u where x); delete from t",
            Engine::Postgres,
        );
        assert_eq!(
            s.iter().map(|x| x.has_where).collect::<Vec<_>>(),
            [true, true, false]
        );
        let d = classify(
            "update t set a = (select max(b) from u where c) ",
            Engine::Postgres,
        );
        assert!(!d[0].has_where);
    }

    #[test]
    fn flags_select_into_at_the_top_level() {
        let s = classify(
            "select a into copy from t; select (select 1) from t",
            Engine::Sqlserver,
        );
        assert_eq!(
            s.iter().map(|x| x.select_into).collect::<Vec<_>>(),
            [true, false]
        );
    }

    #[test]
    fn maps_a_statement_back_to_its_place() {
        let sql = "select 1;\n  drop table t";
        let s = classify(sql, Engine::Postgres);
        assert_eq!(s[1].start, sql.find("drop").unwrap());
        assert_eq!(s[1].text, "drop table t");
        let sql = "select 'é';\n  drop table t";
        assert_eq!(
            classify(sql, Engine::Postgres)[1].start,
            sql.find("drop").unwrap()
        );
    }

    #[test]
    fn keeps_a_sqlite_trigger_together() {
        let sql = "create trigger t after insert on a begin delete from b; update c set x = 1; end; select 1";
        assert_eq!(keywords(sql, Engine::Sqlite), ["CREATE", "SELECT"]);
    }

    #[test]
    fn splits_tsql_without_semicolons() {
        let sql =
            "select 1\nupdate t set a = 1\ndelete from u where id = 2\ninsert into v values (1)";
        assert_eq!(ms(sql), ["SELECT", "UPDATE", "DELETE", "INSERT"]);
    }

    #[test]
    fn splits_on_go_and_ignores_go_in_strings_and_comments() {
        assert_eq!(
            ms("delete from t\nGO\nselect 'x\nGO\ny'"),
            ["DELETE", "SELECT"]
        );
        assert_eq!(ms("/*\nGO\n*/ drop table t"), ["DROP"]);
        assert_eq!(
            ms("select 1\r\ngo 2 -- twice\r\nupdate t set a = 1"),
            ["SELECT", "UPDATE"]
        );
    }

    #[test]
    fn keeps_clauses_that_reuse_a_write_keyword() {
        assert_eq!(
            ms(
                "alter table c add constraint fk foreign key (a) references p(b) on delete cascade on update cascade"
            ),
            ["ALTER"]
        );
        assert_eq!(
            ms(
                "merge t using s on t.id = s.id when matched then update set a = 1 when not matched then insert (id) values (1);"
            ),
            ["MERGE"]
        );
        assert_eq!(ms("grant insert, update on t to u"), ["GRANT"]);
        assert_eq!(ms("alter table t drop column c"), ["ALTER"]);
    }

    #[test]
    fn keeps_a_cte_with_its_delete() {
        let s = classify(
            "with x as (select id from t) delete from u where id in (select id from x)",
            Engine::Sqlserver,
        );
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].keyword, "DELETE");
        assert!(s[0].has_where);
    }

    #[test]
    fn does_not_split_inside_brackets_or_a_procedure_body() {
        assert_eq!(ms("select * from [delete]"), ["SELECT"]);
        assert_eq!(ms("create procedure p as delete from t"), ["CREATE"]);
    }

    #[test]
    fn keeps_offsets_across_batches() {
        let sql = "select 1\nGO\nupdate t set a = 1";
        let s = classify(sql, Engine::Sqlserver);
        assert_eq!(s[1].start, sql.find("update").unwrap());
    }

    #[test]
    fn counts_the_same_writes_as_the_page() {
        let sql = "select 1; insert into t values (1); merge into t using s on true when matched then delete; \
                   replace into t values (1); create table x (a int); grant select on t to u; exec p; execute p; \
                   call p(); copy t from stdin; select a into n from t";
        let writes: Vec<String> = classify(sql, Engine::Postgres)
            .into_iter()
            .filter(|s| is_write(s, Dialect::Postgres))
            .map(|s| s.keyword)
            .collect();
        assert_eq!(
            writes,
            [
                "INSERT", "MERGE", "REPLACE", "CREATE", "GRANT", "EXEC", "EXECUTE", "CALL", "COPY",
                "SELECT"
            ]
        );
        assert!(!has_write(
            "select 1; with c as (select 1) select * from c",
            Engine::Postgres
        ));
    }

    #[test]
    fn has_write_per_engine() {
        assert!(!has_write(
            "select * from t where a = 'drop table x'",
            Engine::Sqlserver
        ));
        assert!(has_write(
            "select 1\ninsert into t values (1)",
            Engine::Sqlserver
        ));
        assert!(has_write("select 1; delete from t", Engine::Sqlite));
        assert!(has_write(
            "with a as (select 1) delete from t",
            Engine::Postgres
        ));
        assert!(!has_write("", Engine::Postgres));
        assert!(!has_write("-- only a comment", Engine::Sqlserver));
    }

    fn my(sql: &str) -> Vec<String> {
        keywords(sql, Engine::Mysql)
    }

    fn my_writes(sql: &str) -> bool {
        has_write(sql, Engine::Mysql)
    }

    #[test]
    fn mysql_reads_pass_and_each_write_keyword_is_caught() {
        for read in [
            "select 1",
            "show tables; describe t; explain select 1; use db",
            "with c as (select 1) select * from c",
            "set @a = 1; set names utf8mb4; set autocommit = 1",
            "set session sql_mode = ''; set @@session.time_zone = '+00:00'",
            "start transaction read only; commit",
            "select 'transaction_read_only'",
            "select 1 as tx_read_only",
        ] {
            assert!(!my_writes(read), "{read}");
        }
        for write in [
            "insert into t values (1)",
            "replace into t values (1)",
            "update t set a = 1",
            "delete from t",
            "load data infile 'f' into table t",
            "create table t (a int)",
            "alter table t add b int",
            "drop table t",
            "truncate t",
            "rename table a to b",
            "grant select on t to u",
            "revoke select on t from u",
            "call p()",
            "handler t open",
            "do sleep(1)",
            "lock tables t write",
            "execute s",
        ] {
            assert!(my_writes(write), "{write}");
        }
    }

    #[test]
    fn mysql_select_into_a_file_or_variable_is_a_write() {
        assert!(my_writes("select * from t into outfile '/tmp/x'"));
        assert!(my_writes("select a from t into dumpfile '/tmp/x'"));
        assert!(my_writes("select a into @v from t"));
        assert!(my_writes(
            "with c as (select 1) select * from c into outfile 'f'"
        ));
        assert!(my_writes("(select 1 into outfile 'f')"));
        assert!(!my_writes("select 'into outfile' as a, `into` from t"));
        assert!(!my_writes("select (select 1) from t"));
    }

    #[test]
    fn mysql_session_control_that_can_lift_read_only_is_flagged() {
        for sql in [
            "set session transaction_read_only = 0",
            "SET SESSION TX_READ_ONLY=OFF",
            "set @@session.transaction_read_only = 0",
            "set @@tx_read_only = false",
            "set @@global.tx_read_only = 0",
            "set global transaction_read_only = 0",
            "set persist transaction_read_only = 0",
            "set transaction_read_only = 0",
            "set `transaction_read_only` = 0",
            "set @@session.`tx_read_only` = 0",
            "set @a = 1, @@session.transaction_read_only = 0",
            "set transaction read write",
            "set session transaction read write",
            "set session transaction read only",
            "set global transaction read write",
            "start transaction read write",
            "START TRANSACTION READ WRITE, WITH CONSISTENT SNAPSHOT",
            "select 1; set session transaction read write",
            "/*!50000 set session transaction_read_only = 0 */",
        ] {
            let s = classify(sql, Engine::Mysql);
            assert!(s.iter().any(|x| x.session_control), "{sql}");
            assert!(my_writes(sql), "{sql}");
        }
        // Other dialects do not read these forms as writes.
        assert!(!has_write(
            "set transaction_read_only = 0",
            Engine::Postgres
        ));
        assert!(!has_write(
            "start transaction read write",
            Engine::Sqlserver
        ));
    }

    #[test]
    fn mysql_hash_and_dash_comments_hide_text_to_the_end_of_the_line() {
        assert!(!my_writes("# drop table t"));
        assert!(!my_writes("select 1 # delete from t"));
        assert!(!my_writes("-- drop table t\nselect 1"));
        assert!(!my_writes("--\tdrop table t"));
        assert_eq!(my("# drop table t\ndrop table t"), ["DROP"]);
        assert_eq!(my("select 1 # x;\n; delete from t"), ["SELECT", "DELETE"]);
        // `--` with no space after is two minus signs, so the rest is code.
        assert_eq!(my("select 1--1; drop table t"), ["SELECT", "DROP"]);
        assert_eq!(my("select 1 --drop table t"), ["SELECT"]);
    }

    #[test]
    fn mysql_block_comments_do_not_nest_and_executable_ones_are_code() {
        assert!(!my_writes("/* drop table t */ select 1"));
        assert!(!my_writes("/*+ index(t i) */ select 1"));
        // Not nested: the first `*/` ends it, so what follows is code.
        assert_eq!(
            my("select 1 /* a /* b */ ; drop table t */"),
            ["SELECT", "DROP"]
        );
        assert_eq!(my("/*!50000 drop table t */"), ["DROP"]);
        assert_eq!(my("/*! drop table t */"), ["DROP"]);
        assert_eq!(my("/*M!100100 drop table t */"), ["DROP"]);
        assert_eq!(
            my("select 1 /*!50000 ; drop table t */"),
            ["SELECT", "DROP"]
        );
        assert!(!my_writes("select /*!40101 1 */, '/*!drop*/'"));
    }

    #[test]
    fn mysql_strings_take_backslash_escapes_and_doubled_quotes() {
        assert_eq!(
            my(r"select 'it\'s; drop table t'; select 2"),
            ["SELECT", "SELECT"]
        );
        assert_eq!(
            my("select 'it''s; drop table t'; select 2"),
            ["SELECT", "SELECT"]
        );
        assert_eq!(
            my(r#"select "a\"b; drop table t"; select 2"#),
            ["SELECT", "SELECT"]
        );
        assert_eq!(
            my(r#"select "a""b; drop table t"; select 2"#),
            ["SELECT", "SELECT"]
        );
        assert_eq!(my(r"select '\\'; drop table t"), ["SELECT", "DROP"]);
        assert_eq!(my("select 'a' 'b'; delete from t"), ["SELECT", "DELETE"]);
        // A double-quoted run is a string, so its text is not a name or a keyword.
        assert!(!my_writes(r#"select "delete from t""#));
    }

    #[test]
    fn mysql_backtick_names_hold_semicolons_and_doubled_backticks() {
        assert_eq!(
            my("select * from `a;b`; delete from t"),
            ["SELECT", "DELETE"]
        );
        assert_eq!(
            my("select * from `a``;drop table t`; select 2"),
            ["SELECT", "SELECT"]
        );
        assert_eq!(my("select `drop`, `delete` from t"), ["SELECT"]);
        assert_eq!(my("select 1 as `it's`; drop table t"), ["SELECT", "DROP"]);
        // Brackets are not a quote in MySQL.
        assert_eq!(my("select a[1]; drop table t"), ["SELECT", "DROP"]);
    }

    #[test]
    fn mysql_delimiter_lines_change_the_terminator() {
        let sql = "select 1;\nDELIMITER //\nCREATE PROCEDURE p()\nBEGIN\n  select 1;\n  delete from t;\nEND//\nDELIMITER ;\nselect 2;";
        let s = classify(sql, Engine::Mysql);
        assert_eq!(
            s.iter().map(|x| x.keyword.as_str()).collect::<Vec<_>>(),
            ["SELECT", "CREATE", "SELECT"]
        );
        assert_eq!(s[1].start, sql.find("CREATE").unwrap());
        assert!(s[1].text.ends_with("END"));
        assert!(my_writes(sql));
        // Back to `;` after the block, and `;` inside the body did not split it.
        assert_eq!(
            my("delimiter $$\nselect 1; select 2$$\ndelimiter ;\ndrop table t;"),
            ["SELECT", "DROP"]
        );
        assert_eq!(
            my("DELIMITER ;;\nselect 1;; delete from t;;"),
            ["SELECT", "DELETE"]
        );
        // The word has to start a line and be followed by an argument.
        assert_eq!(
            my("select 1 delimiter //\n; drop table t"),
            ["SELECT", "DROP"]
        );
        assert_eq!(my("delimiters x; drop table t"), ["DELIMITERS", "DROP"]);
        assert_eq!(my("delimiter\n; drop table t"), ["DELIMITER", "DROP"]);
        // A delimiter does not apply inside a string or comment.
        assert_eq!(
            my("delimiter //\nselect '//' // delete from t//"),
            ["SELECT", "DELETE"]
        );
        assert_eq!(
            my("delimiter //\nselect 1 /* // */ // drop table t//"),
            ["SELECT", "DROP"]
        );
        // A pending statement ends at a `DELIMITER` line.
        assert_eq!(
            my("select 1\ndelimiter //\ndrop table t//"),
            ["SELECT", "DROP"]
        );
        // A backslash cannot be in a delimiter, as in the client, so the line stays SQL.
        assert_eq!(
            my("delimiter \\\\\nselect 1; drop table t"),
            ["DELIMITER", "DROP"]
        );
    }

    #[test]
    fn mysql_delimiter_ends_a_word_it_touches() {
        let sql = "delimiter $$\nCREATE PROCEDURE p() BEGIN select 1; END$$\ndelimiter ;\nselect 2$$ 3;";
        let spans = mysql_statement_spans(sql);
        let texts: Vec<&str> = spans.iter().map(|&(s, e)| &sql[s..e]).collect();
        assert_eq!(texts[0], "CREATE PROCEDURE p() BEGIN select 1; END");
        assert_eq!(texts[1], "select 2$$ 3");
    }

    #[test]
    fn mysql_reads_a_write_behind_a_with_clause() {
        assert_eq!(
            my("with c as (select 1) delete from t where a in (select * from c)"),
            ["DELETE"]
        );
        assert_eq!(
            my("with recursive r(n) as (select 1 union all select n + 1 from r where n < 3) update t join r on t.a = r.n set t.b = 1"),
            ["UPDATE"]
        );
        assert!(my_writes(
            "with c as (select 1) insert into t select * from c"
        ));
        assert!(!my_writes("with c as (select 'delete') select * from c"));
    }

    #[test]
    fn mysql_keeps_offsets_and_where() {
        let sql = "select 'é' # é\n; delete from t where a = 1; delete from u";
        let s = classify(sql, Engine::Mysql);
        assert_eq!(s[1].start, sql.find("delete from t").unwrap());
        assert_eq!(
            s.iter().map(|x| x.has_where).collect::<Vec<_>>(),
            [false, true, false]
        );
    }
}
