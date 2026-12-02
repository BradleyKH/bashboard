// Write classifier for the Database pane (docs/design/database.md section 4.33): which
// statements of a script the pane asks about before running. It is a seatbelt, not a parser. It
// reads each statement's first keyword and a few shapes, so it misses a write hidden in a
// function call (`SELECT drop_everything()`), dynamic SQL, or `EXPLAIN ANALYZE DELETE ...`, and
// it can ask about a statement that is harmless. Pure, no DOM.

import {
  goBatches,
  splitStatements,
  type Dialect,
  type SqlToken,
  type StatementSpan,
} from './sqlDialect';

export interface ClassifiedStatement {
  /**
   * The first keyword after comments and a leading CTE list, upper-cased; empty if there is none.
   * When that main statement only reads but a CTE body writes (`WITH x AS (DELETE ...) SELECT`),
   * it is that body's keyword instead, and `hasWhere` is the body's.
   */
  keyword: string;
  text: string;
  /** Where `text` starts in the script. */
  start: number;
  /** A `WHERE` outside any parentheses, so one inside a subquery does not count. */
  hasWhere: boolean;
  /** A `SELECT` with a top-level `INTO`, which creates a table. */
  selectInto: boolean;
  /**
   * MySQL only: a `SET` or `START TRANSACTION` that could lift a read-only session or
   * transaction, which MySQL's own read-only mode lets a query do.
   */
  liftsReadOnly: boolean;
}

export type ConfirmReason = 'no-where' | 'destructive' | 'write';

export interface Confirmation {
  statement: ClassifiedStatement;
  /**
   * `no-where` is an UPDATE or DELETE with no top-level WHERE, `destructive` a DROP, TRUNCATE,
   * or ALTER, and `write` any other write on a connection that guards every write.
   */
  reason: ConfirmReason;
}

export interface ConfirmOptions {
  /** A `prod`-tagged connection: every write is confirmed, whatever `confirmWrites` says. */
  prod: boolean;
  /** A SQL Server connection marked read-only, which the engine cannot enforce: every write is confirmed. */
  sqlServerReadOnly: boolean;
  /** `database.confirmWrites`: the unfiltered UPDATE or DELETE and the destructive DDL are confirmed. */
  confirmWrites: boolean;
}

// What counts as a write on a connection that guards them all. DDL is spelled out because the
// first keyword is all that is read.
const WRITES = new Set([
  'INSERT', 'UPDATE', 'DELETE', 'MERGE', 'REPLACE', 'UPSERT',
  'CREATE', 'ALTER', 'DROP', 'TRUNCATE', 'RENAME', 'COMMENT',
  'GRANT', 'REVOKE', 'DENY',
  'EXEC', 'EXECUTE', 'CALL', 'DO', 'COPY', 'BULK',
  'VACUUM', 'REINDEX', 'CLUSTER', 'REFRESH', 'ATTACH', 'DETACH',
]);
// MySQL's writes beyond that list.
const MYSQL_WRITES = new Set(['LOAD', 'HANDLER', 'LOCK']);
const DESTRUCTIVE = new Set(['DROP', 'TRUNCATE', 'ALTER']);

// The keywords that begin the main statement after a CTE list.
const CTE_BODY = new Set(['SELECT', 'INSERT', 'UPDATE', 'DELETE', 'MERGE', 'VALUES']);

/** Where `WITH name AS (...), ...` ends: the first top-level body keyword, since CTE bodies are parenthesized. */
function bodyIndex(sql: string, tokens: SqlToken[]): number {
  let depth = 0;
  for (let i = 1; i < tokens.length; i++) {
    const t = tokens[i];
    if (t.kind === 'punct') {
      const c = sql[t.start];
      if (c === '(') depth++;
      else if (c === ')') depth = Math.max(0, depth - 1);
    } else if (depth === 0 && t.kind === 'word' && CTE_BODY.has(t.word as string)) return i;
  }
  return 0;
}

// The keywords that make a CTE body data-modifying (Postgres runs them even when the main
// statement only selects from the result).
const CTE_WRITES = new Set(['INSERT', 'UPDATE', 'DELETE', 'MERGE']);

/** A top-level WHERE from `from` (a statement's first token, or a CTE body's open parenthesis) to where it closes. */
function whereAt(sql: string, tokens: SqlToken[], from: number): boolean {
  const nested = tokens[from]?.kind === 'punct' && sql[tokens[from].start] === '(';
  let depth = 0;
  for (let i = from; i < tokens.length; i++) {
    const t = tokens[i];
    if (t.kind === 'punct') {
      const c = sql[t.start];
      if (c === '(') depth++;
      else if (c === ')') {
        depth = Math.max(0, depth - 1);
        if (nested && depth === 0) return false;
      }
    } else if (depth === (nested ? 1 : 0) && t.kind === 'word' && t.word === 'WHERE') return true;
  }
  return false;
}

/**
 * The data-modifying CTE bodies before `end`: each `(` after AS, MATERIALIZED, or NOT
 * MATERIALIZED whose first word writes, at any depth, so a CTE list nested in a CTE counts too.
 */
function cteWrites(sql: string, tokens: SqlToken[], end: number): { keyword: string; open: number }[] {
  const out: { keyword: string; open: number }[] = [];
  for (let i = 1; i + 1 < end; i++) {
    const t = tokens[i];
    const prev = tokens[i - 1];
    const next = tokens[i + 1];
    if (
      t.kind === 'punct' &&
      sql[t.start] === '(' &&
      prev.kind === 'word' &&
      (prev.word === 'AS' || prev.word === 'MATERIALIZED') &&
      next.kind === 'word' &&
      CTE_WRITES.has(next.word as string)
    ) {
      out.push({ keyword: next.word as string, open: i });
    }
  }
  return out;
}

const SET_SCOPES = new Set(['SESSION', 'GLOBAL', 'LOCAL', 'PERSIST', 'PERSIST_ONLY']);

function hasReadWrite(words: string[]): boolean {
  return words.some((w, i) => w === 'READ' && words[i + 1] === 'WRITE');
}

/**
 * MySQL statements that could turn read-only off: any assignment of `transaction_read_only` or
 * `tx_read_only` (`SET GLOBAL x`, `SET @@session.x`, and the like), any `SET [scope] TRANSACTION`,
 * and `START TRANSACTION READ WRITE`. Isolation-level changes count with `READ WRITE`, as in
 * classify.rs, since telling the two apart is not worth a mistake.
 */
function liftsReadOnly(tokens: SqlToken[], keyword: string): boolean {
  const words = tokens.filter((t) => t.kind === 'word').map((t) => t.word as string);
  if (keyword === 'START') return words[1] === 'TRANSACTION' && hasReadWrite(words);
  if (keyword !== 'SET') return false;
  if (words.some((w) => w === 'TRANSACTION_READ_ONLY' || w === 'TX_READ_ONLY')) return true;
  const scoped = SET_SCOPES.has(words[1]);
  return (scoped ? words[2] : words[1]) === 'TRANSACTION';
}

function classifySpan(sql: string, span: StatementSpan, offset: number, dialect: Dialect): ClassifiedStatement {
  const { tokens } = span;
  const withList = tokens[0]?.kind === 'word' && tokens[0].word === 'WITH';
  let at = withList ? bodyIndex(sql, tokens) : 0;
  // MySQL allows `(SELECT ...) UNION (SELECT ...) INTO OUTFILE ...`, so the keyword is read past
  // any opening parentheses.
  if (dialect === 'mysql') {
    while (tokens[at]?.kind === 'punct' && sql[tokens[at].start] === '(') at++;
  }
  const head = tokens[at];
  let keyword = head?.kind === 'word' ? (head.word as string) : '';
  let depth = 0;
  let selectInto = false;
  for (let i = at; i < tokens.length; i++) {
    const t = tokens[i];
    if (t.kind === 'punct') {
      const c = sql[t.start];
      if (c === '(') depth++;
      else if (c === ')') depth = Math.max(0, depth - 1);
    } else if (depth === 0 && t.kind === 'word' && t.word === 'INTO' && keyword === 'SELECT') {
      selectInto = true;
    }
  }
  let hasWhere = whereAt(sql, tokens, at);
  if (withList && !WRITES.has(keyword) && !selectInto) {
    // A read over a CTE that writes reports the CTE's write, preferring an unfiltered UPDATE or
    // DELETE so the no-WHERE confirmation still fires.
    const bodies = cteWrites(sql, tokens, at || tokens.length).map((b) => ({
      keyword: b.keyword,
      hasWhere: whereAt(sql, tokens, b.open),
    }));
    const pick =
      bodies.find((b) => (b.keyword === 'UPDATE' || b.keyword === 'DELETE') && !b.hasWhere) ?? bodies[0];
    if (pick) ({ keyword, hasWhere } = pick);
  }
  return {
    keyword,
    text: sql.slice(span.start, span.end),
    start: span.start + offset,
    hasWhere,
    selectInto,
    liftsReadOnly: dialect === 'mysql' && liftsReadOnly(tokens, keyword),
  };
}

// ---- T-SQL ---------------------------------------------------------------------------------

// T-SQL needs no semicolons, so `DELETE FROM a DELETE FROM b` is two statements. A write keyword
// at the top level starts a new one, unless the word before it shows it is part of a clause:
// `ON DELETE CASCADE`, `FOR UPDATE`, `THEN INSERT` in a MERGE, `AFTER INSERT` or `INSTEAD OF
// DELETE` on a trigger, `WITH EXECUTE AS`, a comma in a trigger event or privilege list, and
// the privilege after GRANT, REVOKE, or DENY.
const TSQL_STARTS = new Set([
  'INSERT', 'UPDATE', 'DELETE', 'MERGE', 'DROP', 'TRUNCATE', 'ALTER', 'CREATE',
  'GRANT', 'REVOKE', 'DENY', 'EXEC', 'EXECUTE', 'BULK',
]);
const CLAUSE_PREV = new Set(['ON', 'FOR', 'THEN', 'AFTER', 'OF', 'WITH', 'GRANT', 'REVOKE', 'DENY']);
// These must be alone in their batch, so what follows is their body, not more statements.
const DEFINITIONS = new Set(['PROC', 'PROCEDURE', 'FUNCTION', 'TRIGGER', 'VIEW']);

function splitAtWriteKeywords(sql: string, tokens: SqlToken[]): SqlToken[][] {
  const parts: SqlToken[][] = [];
  let cur: SqlToken[] = [];
  let depth = 0;
  let cteOpen = false;
  for (const t of tokens) {
    if (t.kind === 'punct') {
      const c = sql[t.start];
      if (c === '(') depth++;
      else if (c === ')') depth = Math.max(0, depth - 1);
    }
    if (cur.length > 0 && depth === 0 && t.kind === 'word') {
      const word = t.word as string;
      const first = cur[0].word;
      const prev = cur[cur.length - 1];
      if (cteOpen && CTE_BODY.has(word)) {
        cteOpen = false; // the main statement of `WITH ... DELETE`, not a new one
      } else if (TSQL_STARTS.has(word)) {
        const afterClause = prev.kind === 'word' ? CLAUSE_PREV.has(prev.word as string) : sql[prev.start] === ',';
        const inDefinition =
          (first === 'CREATE' || first === 'ALTER') &&
          cur.slice(1, 4).some((x) => x.kind === 'word' && DEFINITIONS.has(x.word as string));
        const inAlter = first === 'ALTER' && (word === 'DROP' || word === 'ALTER');
        if (!afterClause && !inDefinition && !inAlter) {
          parts.push(cur);
          cur = [];
          cteOpen = false;
        }
      }
    }
    if (cur.length === 0) cteOpen = t.kind === 'word' && t.word === 'WITH';
    cur.push(t);
  }
  if (cur.length > 0) parts.push(cur);
  return parts;
}

function spansOf(sql: string, dialect: Dialect): { span: StatementSpan; offset: number; sql: string }[] {
  if (dialect !== 'sqlserver') return splitStatements(sql, dialect).map((span) => ({ span, offset: 0, sql }));
  const out: { span: StatementSpan; offset: number; sql: string }[] = [];
  for (const batch of goBatches(sql)) {
    for (const span of splitStatements(batch.text, 'sqlserver')) {
      for (const tokens of splitAtWriteKeywords(batch.text, span.tokens)) {
        out.push({
          span: { start: tokens[0].start, end: tokens[tokens.length - 1].end, tokens },
          offset: batch.start,
          sql: batch.text,
        });
      }
    }
  }
  return out;
}

/** Each statement of the script with its first keyword (after comments and a CTE list) and shape. */
export function classify(sql: string, dialect: Dialect): ClassifiedStatement[] {
  return spansOf(sql, dialect).map(({ span, offset, sql: text }) => classifySpan(text, span, offset, dialect));
}

function isWrite(s: ClassifiedStatement, dialect: Dialect): boolean {
  return WRITES.has(s.keyword) || s.selectInto || s.liftsReadOnly || (dialect === 'mysql' && MYSQL_WRITES.has(s.keyword));
}

/** The statements to ask about before running the script, in order. */
export function confirmationsFor(
  sql: string,
  dialect: Dialect,
  options: ConfirmOptions,
): Confirmation[] {
  const guarded = options.prod || (dialect === 'sqlserver' && options.sqlServerReadOnly);
  const out: Confirmation[] = [];
  for (const statement of classify(sql, dialect)) {
    if (!isWrite(statement, dialect)) continue;
    let reason: ConfirmReason | null = null;
    if (options.confirmWrites) {
      if (DESTRUCTIVE.has(statement.keyword)) reason = 'destructive';
      else if ((statement.keyword === 'UPDATE' || statement.keyword === 'DELETE') && !statement.hasWhere) {
        reason = 'no-where';
      }
    }
    if (!reason && guarded) reason = 'write';
    if (reason) out.push({ statement, reason });
  }
  return out;
}
