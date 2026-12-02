// Query editor model (docs/design/database.md section 4.33): which keys run or cancel, what a
// run covers, and the span an error offset underlines. Pure, no DOM.

import { primaryOnly } from './platform';
import { goBatches, splitStatements, statementAt, type Dialect } from './sqlDialect';

type KeyLike = Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey'>;
type Os = Parameters<typeof primaryOnly>[1];

export type QueryKey = 'run' | 'runAll' | 'cancel';

/**
 * What a key press asks of the editor. Ctrl+Enter (Cmd+Enter on macOS) and F5 run the selection
 * or the statement at the cursor; Ctrl+Shift+Enter runs everything; Esc cancels.
 */
export function queryKey(e: KeyLike, os?: Os): QueryKey | null {
  if (e.altKey) return null;
  if (e.key === 'Enter' && primaryOnly(e, os)) return e.shiftKey ? 'runAll' : 'run';
  if (e.key === 'F5' && !e.ctrlKey && !e.metaKey && !e.shiftKey) return 'run';
  if (e.key === 'Escape' && !e.ctrlKey && !e.metaKey && !e.shiftKey) return 'cancel';
  return null;
}

export interface RunTarget {
  sql: string;
  /** Where `sql` starts in the editor's text, which an error offset in it is added to. */
  start: number;
}

/**
 * A selection runs as it stands; with none, the statement (the `GO` batch on SQL Server) around
 * the cursor. Null if nothing to run.
 */
export function runTarget(
  text: string,
  from: number,
  to: number,
  dialect: Dialect = 'sqlite',
): RunTarget | null {
  if (from !== to) {
    const start = Math.min(from, to);
    const sql = text.slice(start, Math.max(from, to));
    return sql.trim() === '' ? null : { sql, start };
  }
  const at = statementAt(text, from, dialect);
  return at ? { sql: at.text, start: at.start } : null;
}

/** Past this many characters the current-statement scan is skipped, so typing in a huge script stays cheap. */
export const MAX_HIGHLIGHT_CHARS = 200_000;

/**
 * The span Ctrl+Enter would run with no selection, for the editor to highlight; null when the
 * highlight would tell the user nothing: a selection (that is what runs), blank or very large
 * text, or a single statement, where running at the cursor and running everything are the same.
 */
export function currentStatementRange(
  text: string,
  from: number,
  to: number,
  dialect: Dialect = 'sqlite',
): { from: number; to: number } | null {
  if (from !== to || text.length > MAX_HIGHLIGHT_CHARS || text.trim() === '') return null;
  const count = dialect === 'sqlserver' ? goBatches(text).length : splitStatements(text, dialect).length;
  if (count < 2) return null;
  const at = statementAt(text, from, dialect);
  return at ? { from: at.start, to: at.start + at.text.length } : null;
}

/** The whole text, or null when it is blank. */
export function wholeTarget(text: string): RunTarget | null {
  return text.trim() === '' ? null : { sql: text, start: 0 };
}

const WORD = /[\p{L}\p{N}_$]/u;

/**
 * The range to underline for an error at `offset` (UTF-16 units, as the editor's own indices):
 * the word there, or a single character when it is not in a word. An offset at or past the end
 * underlines the last character. Null for an empty text.
 */
export function errorSpan(text: string, offset: number): [number, number] | null {
  if (text.length === 0) return null;
  const at = Math.min(Math.max(0, Math.trunc(offset)), text.length - 1);
  // Never start inside a surrogate pair.
  const low = text.charCodeAt(at) >= 0xdc00 && text.charCodeAt(at) <= 0xdfff;
  const from = low && at > 0 ? at - 1 : at;
  const first = String.fromCodePoint(text.codePointAt(from) ?? 0);
  if (!WORD.test(first)) return [from, Math.min(text.length, from + Math.max(1, first.length))];
  let end = from;
  for (const ch of text.slice(from)) {
    if (!WORD.test(ch)) break;
    end += ch.length;
  }
  return [from, end];
}
