// SQL dialects for the Database pane (docs/design/database.md section 4.33): identifier quoting
// and the canned browse queries, a lexer that knows each engine's quoting, statement splitting
// for run-at-cursor, SQL Server `GO` batches, and MySQL `DELIMITER` lines. Pure, no DOM.

import type { Engine } from './connectionsModel';

export type Dialect = 'sqlite' | 'postgres' | 'sqlserver' | 'mysql';

/** The dialect for a saved connection's engine. */
export function dialectFor(engine: Engine): Dialect {
  if (engine === 'postgres') return 'postgres';
  if (engine === 'sqlserver') return 'sqlserver';
  if (engine === 'mysql') return 'mysql';
  return 'sqlite';
}

/** `"x"` with quotes doubled, `[x]` with `]` doubled for SQL Server, or a backtick-quoted name with backticks doubled for MySQL. */
export function quoteIdent(dialect: Dialect, name: string): string {
  if (dialect === 'sqlserver') return `[${name.replace(/]/g, ']]')}]`;
  if (dialect === 'mysql') return `\`${name.replace(/`/g, '``')}\``;
  return `"${name.replace(/"/g, '""')}"`;
}

/** A dotted path of quoted identifiers, such as `"public"."orders"`. */
export function qualifiedName(dialect: Dialect, path: string[]): string {
  return path.map((part) => quoteIdent(dialect, part)).join('.');
}

function tableRef(dialect: Dialect, schema: string | null, table: string): string {
  return qualifiedName(dialect, schema ? [schema, table] : [table]);
}

/** The "select top rows" query for a table; a null schema leaves the name unqualified (SQLite). */
export function selectTopSql(dialect: Dialect, schema: string | null, table: string, n: number): string {
  const ref = tableRef(dialect, schema, table);
  return dialect === 'sqlserver' ? `SELECT TOP (${n}) * FROM ${ref}` : `SELECT * FROM ${ref} LIMIT ${n}`;
}

/** The "count rows" query for a table. */
export function countRowsSql(dialect: Dialect, schema: string | null, table: string): string {
  // COUNT_BIG, because COUNT overflows an int on a table past 2 billion rows.
  const fn = dialect === 'sqlserver' ? 'COUNT_BIG(*)' : 'COUNT(*)';
  return `SELECT ${fn} FROM ${tableRef(dialect, schema, table)}`;
}

// ---- Lexer ---------------------------------------------------------------------------------

// `directive` is a MySQL `DELIMITER x` line, which the client reads rather than the server: it
// is not part of any statement.
export type TokenKind = 'word' | 'string' | 'ident' | 'comment' | 'punct' | 'directive';

export interface SqlToken {
  kind: TokenKind;
  start: number;
  end: number;
  /** Upper-cased text of a `word` token (keywords, names, and numbers alike). */
  word?: string;
}

const WORD_START = /[A-Za-z0-9_]/;
const WORD_PART = /[A-Za-z0-9_$]/;
const WHITESPACE = /\s/;
// MySQL starts a `--` comment only when the dashes are followed by whitespace or a control
// character (or end the text), so `1--1` is arithmetic.
const MYSQL_DASH_COMMENT = /^--(?:[\s\u0000-\u001f]|$)/;
// Sticky, so it only matches at the position asked for. A tag cannot start with a digit, which
// keeps the `$1` parameter marker from opening a quote.
const DOLLAR_QUOTE = /\$(?:[A-Za-z_\u0080-￿][A-Za-z0-9_\u0080-￿]*)?\$/y;

// A MySQL `DELIMITER x` line, as the mysql client reads it: the word, then the new terminator.
const DELIMITER_LINE = /^delimiter[ \t]+\S/i;

function lineEnd(sql: string, from: number): number {
  const end = sql.indexOf('\n', from);
  return end < 0 ? sql.length : end;
}

function onlyBlankBefore(sql: string, at: number): boolean {
  return /^[ \t]*$/.test(sql.slice(sql.lastIndexOf('\n', at - 1) + 1, at));
}

/** The index just past the quote that closes the one at `from`; a doubled quote is an escape. */
function endOfQuoted(sql: string, from: number, quote: string, backslash: boolean): number {
  let j = from + 1;
  while (j < sql.length) {
    if (backslash && sql[j] === '\\') j += 2;
    else if (sql[j] === quote) {
      if (sql[j + 1] === quote) j += 2;
      else return j + 1;
    } else j++;
  }
  return sql.length;
}

function dollarQuoteAt(sql: string, i: number): number {
  DOLLAR_QUOTE.lastIndex = i;
  const m = DOLLAR_QUOTE.exec(sql);
  if (!m) return -1;
  const close = sql.indexOf(m[0], i + m[0].length);
  return close < 0 ? sql.length : close + m[0].length;
}

/**
 * Splits `sql` into tokens, leaving whitespace out. What hides a `;` differs by engine: SQLite
 * has backtick and `[bracket]` identifiers and flat comments; Postgres has `$tag$` dollar quotes,
 * `E'..'` strings where a backslash escapes, and nested comments; SQL Server has `[bracket]`
 * identifiers (`]]` is a literal `]`) and nested comments; MySQL has `#` and `-- ` comments,
 * unnested block comments, `'` and `"` strings where a backslash escapes, and backtick
 * identifiers. A MySQL executable comment (`/*!` or `/*M!`, then an optional version) is
 * code: only its opening and closing are comment tokens. An unterminated string, quote, or
 * comment runs to the end of the text.
 */
export function scanSql(sql: string, dialect: Dialect): SqlToken[] {
  const out: SqlToken[] = [];
  const mysql = dialect === 'mysql';
  const nestedComments = dialect === 'postgres' || dialect === 'sqlserver';
  let inExecComment = false;
  let i = 0;
  while (i < sql.length) {
    const ch = sql[i];
    const next = sql[i + 1];
    if (WHITESPACE.test(ch)) {
      i++;
    } else if (inExecComment && ch === '*' && next === '/') {
      out.push({ kind: 'comment', start: i, end: i + 2 });
      inExecComment = false;
      i += 2;
    } else if (mysql && ch === '/' && next === '*' && (sql[i + 2] === '!' || sql.startsWith('M!', i + 2))) {
      // `/*!` and MariaDB's `/*M!` run their contents; a version number after it is skipped. A
      // version above the server's makes it a plain comment there, which is the safe side to miss.
      let j = i + (sql[i + 2] === '!' ? 3 : 4);
      while (j < sql.length && sql[j] >= '0' && sql[j] <= '9') j++;
      out.push({ kind: 'comment', start: i, end: j });
      inExecComment = true;
      i = j;
    } else if (mysql && (ch === '#' || (ch === '-' && MYSQL_DASH_COMMENT.test(sql.slice(i, i + 3))))) {
      let end = sql.indexOf('\n', i);
      if (end < 0) end = sql.length;
      out.push({ kind: 'comment', start: i, end });
      i = end;
    } else if (ch === '-' && next === '-' && !mysql) {
      let end = sql.indexOf('\n', i);
      if (end < 0) end = sql.length;
      out.push({ kind: 'comment', start: i, end });
      i = end;
    } else if (ch === '/' && next === '*') {
      let depth = 1;
      let j = i + 2;
      while (j < sql.length && depth > 0) {
        if (sql[j] === '*' && sql[j + 1] === '/') {
          depth--;
          j += 2;
        } else if (nestedComments && sql[j] === '/' && sql[j + 1] === '*') {
          depth++;
          j += 2;
        } else j++;
      }
      const end = Math.min(j, sql.length);
      out.push({ kind: 'comment', start: i, end });
      i = end;
    } else if (ch === "'" || (mysql && ch === '"')) {
      // MySQL reads `"` as a string too (ANSI_QUOTES, which would make it an identifier, is not
      // assumed), and a backslash escapes in both.
      const end = endOfQuoted(sql, i, ch, mysql);
      out.push({ kind: 'string', start: i, end });
      i = end;
    } else if (ch === '"' || (ch === '`' && (dialect === 'sqlite' || mysql))) {
      const end = endOfQuoted(sql, i, ch, false);
      out.push({ kind: 'ident', start: i, end });
      i = end;
    } else if (ch === '[' && (dialect === 'sqlite' || dialect === 'sqlserver')) {
      // A bracket is array syntax in Postgres and nothing in MySQL, so only these two quote with it.
      let j = i + 1;
      while (j < sql.length) {
        if (sql[j] === ']') {
          if (dialect === 'sqlserver' && sql[j + 1] === ']') j += 2;
          else break;
        } else j++;
      }
      const end = Math.min(j + 1, sql.length);
      out.push({ kind: 'ident', start: i, end });
      i = end;
    } else if (ch === '$' && dialect === 'postgres' && dollarQuoteAt(sql, i) >= 0) {
      const end = dollarQuoteAt(sql, i);
      out.push({ kind: 'string', start: i, end });
      i = end;
    } else if (WORD_START.test(ch)) {
      let j = i + 1;
      while (j < sql.length && WORD_PART.test(sql[j])) j++;
      if (dialect === 'postgres' && j - i === 1 && (ch === 'e' || ch === 'E') && sql[j] === "'") {
        const end = endOfQuoted(sql, j, "'", true);
        out.push({ kind: 'string', start: i, end });
        i = end;
      } else if (mysql && DELIMITER_LINE.test(sql.slice(i, lineEnd(sql, i))) && onlyBlankBefore(sql, i)) {
        const end = lineEnd(sql, i);
        out.push({ kind: 'directive', start: i, end: i + sql.slice(i, end).trimEnd().length });
        i = end;
      } else {
        out.push({ kind: 'word', start: i, end: j, word: sql.slice(i, j).toUpperCase() });
        i = j;
      }
    } else {
      out.push({ kind: 'punct', start: i, end: i + 1 });
      i++;
    }
  }
  return out;
}

// ---- Statement splitting -------------------------------------------------------------------

/** One `;`-terminated statement of a script. */
export interface StatementSpan {
  /** Trimmed text bounds, excluding the terminating `;`. */
  start: number;
  end: number;
  /** The statement's tokens apart from comments. */
  tokens: SqlToken[];
}

interface Segment extends StatementSpan {
  /** The range this segment answers a cursor in: from after the previous `;` through its own. */
  rawStart: number;
  rawEnd: number;
}

function splitSegments(sql: string, dialect: Dialect): Segment[] {
  const segments: Segment[] = [];
  let rawStart = 0;
  let first = -1; // first and last token edges in this segment, comments included
  let last = -1;
  let code: SqlToken[] = [];
  let words: string[] = [];
  let inTriggerBody = false;
  let caseDepth = 0;
  // MySQL scripts change the terminator with `DELIMITER` so a routine body can hold `;`.
  let terminator = ';';
  let skipTo = 0;

  const close = (rawEnd: number) => {
    if (code.length > 0) {
      segments.push({ rawStart, rawEnd, start: first, end: last, tokens: code });
    }
    rawStart = rawEnd;
    first = last = -1;
    code = [];
    words = [];
    inTriggerBody = false;
    caseDepth = 0;
  };
  // A SQLite trigger body holds `;`-terminated statements between BEGIN and its closing END.
  const isTrigger = () =>
    words[0] === 'CREATE' &&
    (words[1] === 'TRIGGER' || ((words[1] === 'TEMP' || words[1] === 'TEMPORARY') && words[2] === 'TRIGGER'));

  const record = (t: SqlToken) => {
    if (first < 0) first = t.start;
    last = t.end;
    if (t.kind === 'comment') return;
    code.push(t);
    if (t.kind !== 'word') return;
    if (words.length < 4) words.push(t.word as string);
    if (dialect !== 'sqlite') return;
    if (t.word === 'BEGIN' && !inTriggerBody && isTrigger()) inTriggerBody = true;
    else if (inTriggerBody && t.word === 'CASE') caseDepth++;
    else if (inTriggerBody && t.word === 'END') {
      if (caseDepth > 0) caseDepth--;
      else inTriggerBody = false;
    }
  };

  // Where a custom terminator begins in `t`, or -1. A word swallows the characters around it, so
  // `end$$` is one word token and the terminator can sit anywhere inside it.
  const customTerminatorAt = (t: SqlToken): number => {
    if (t.kind === 'punct') return sql.startsWith(terminator, t.start) ? t.start : -1;
    if (t.kind !== 'word') return -1;
    const at = sql.indexOf(terminator, t.start);
    return at >= 0 && at < t.end ? at : -1;
  };

  const tokens = scanSql(sql, dialect);
  for (let n = 0; n < tokens.length; n++) {
    const t = tokens[n];
    if (t.start < skipTo) continue;
    if (t.kind === 'directive') {
      // The line is the client's, not a statement; one still open ends where it starts.
      close(t.start);
      terminator = /^delimiter[ \t]+(\S+)/i.exec(sql.slice(t.start, t.end))?.[1] ?? ';';
      rawStart = t.end;
      continue;
    }
    if (terminator === ';') {
      if (t.kind === 'punct' && sql[t.start] === ';' && !inTriggerBody) close(t.end);
      else record(t);
      continue;
    }
    const at = customTerminatorAt(t);
    if (at < 0) {
      record(t);
      continue;
    }
    // The part of a word before the terminator ends this statement; the part after starts the
    // next, so it goes back through the loop as a word of its own.
    if (at > t.start) record({ ...t, end: at, word: sql.slice(t.start, at).toUpperCase() });
    skipTo = at + terminator.length;
    close(skipTo);
    if (skipTo < t.end) {
      tokens[n] = { kind: 'word', start: skipTo, end: t.end, word: sql.slice(skipTo, t.end).toUpperCase() };
      n--;
    }
  }
  close(sql.length);
  return segments;
}

/** The statements of `sql` that hold code, split on `;` the way `statementAt` splits. */
export function splitStatements(sql: string, dialect: Dialect): StatementSpan[] {
  return splitSegments(sql, dialect).map(({ start, end, tokens }) => ({ start, end, tokens }));
}

// ---- GO batches ----------------------------------------------------------------------------

export interface GoBatch {
  /** The batch's text without surrounding whitespace, and where it starts in the script. */
  text: string;
  start: number;
  /** How many times the batch runs: the number after `GO`, 1 without one. */
  count: number;
}

interface RawBatch extends GoBatch {
  /** The range a cursor in this batch answers to, through the end of its `GO` line. */
  rawStart: number;
  rawEnd: number;
}

const GO_REST = /^[ \t]*(\d+)?[ \t]*(?:--[^\r\n]*)?\r?$/;

// Found with the SQL Server lexer, so a `GO` line inside a string or a comment stays where it
// is. A `GO` line is only that word, an optional count, and an optional `--` comment, as sqlcmd
// and SSMS read it. Batches with nothing but comments are dropped.
function splitBatches(sql: string): RawBatch[] {
  const batches: RawBatch[] = [];
  let from = 0; // where the current batch's raw range begins
  let skipTo = 0;
  let inBatch: SqlToken[] = [];

  const push = (rawEnd: number, count: number) => {
    if (inBatch.some((t) => t.kind !== 'comment')) {
      const start = inBatch[0].start;
      const end = inBatch[inBatch.length - 1].end;
      batches.push({ text: sql.slice(start, end), start, count, rawStart: from, rawEnd });
    }
    inBatch = [];
  };

  for (const t of scanSql(sql, 'sqlserver')) {
    if (t.start < skipTo) continue;
    if (t.kind === 'word' && t.word === 'GO') {
      const lineStart = sql.lastIndexOf('\n', t.start - 1) + 1;
      if (sql.slice(lineStart, t.start).trim() === '') {
        let lineEnd = sql.indexOf('\n', t.end);
        if (lineEnd < 0) lineEnd = sql.length;
        const m = GO_REST.exec(sql.slice(t.end, lineEnd));
        if (m) {
          push(lineEnd, m[1] === undefined ? 1 : parseInt(m[1], 10));
          from = Math.min(lineEnd + 1, sql.length);
          skipTo = lineEnd;
          continue;
        }
      }
    }
    inBatch.push(t);
  }
  push(sql.length, 1);
  return batches;
}

/** The batches of a SQL Server script, split on lines holding only `GO` (any case, optional count). */
export function goBatches(sql: string): GoBatch[] {
  return splitBatches(sql).map(({ text, start, count }) => ({ text, start, count }));
}

// ---- Run at cursor -------------------------------------------------------------------------

/**
 * The statement the cursor is in, for run-at-cursor: its trimmed text (without the closing `;`)
 * and the offset where that text starts, so an error offset in the statement maps back into the
 * editor. A cursor just after a `;` still belongs to the statement it ends; one past any
 * whitespace belongs to the next. In trailing blank space it falls back to the last statement.
 * Quotes, quoted identifiers, and comments hide a `;` as `scanSql` describes for the dialect,
 * and a SQLite trigger body between BEGIN and END is one statement. For SQL Server the unit is
 * the `GO` batch instead, since `;` is optional there; a cursor on a `GO` line belongs to the
 * batch above it.
 */
export function statementAt(
  sql: string,
  cursor: number,
  dialect: Dialect = 'sqlite',
): { text: string; start: number } | null {
  const units: { rawStart: number; rawEnd: number; start: number; end: number }[] =
    dialect === 'sqlserver'
      ? splitBatches(sql).map((b) => ({ ...b, end: b.start + b.text.length }))
      : splitSegments(sql, dialect);
  if (units.length === 0) return null;
  const c = Math.max(0, Math.min(cursor, sql.length));
  const hit =
    units.find((s) => c >= s.rawStart && c <= s.rawEnd) ??
    [...units].reverse().find((s) => s.rawEnd <= c) ??
    units[0];
  return { text: sql.slice(hit.start, hit.end), start: hit.start };
}
