// Database pane model (docs/design/database.md section 4.33): the run event wire format, the
// result accumulator, and result shaping for copy and the JSON view. Pure, no DOM. Statement
// splitting lives in sqlDialect.ts and write classification in writeClassifier.ts.

/** A value that was cut for size: text over 64 KiB, or binary cut to its first 256 bytes as hex. */
export interface CutCell {
  cut: string;
  fullLength: number;
  binary: boolean;
}

export type Cell = null | boolean | number | string | CutCell;

export interface ColumnInfo {
  name: string;
  typeName: string;
  nullable: boolean | null;
  /** A JSON or JSONB column, which arrives as text. */
  json: boolean;
}

/** One event of a run, as the core's `db_run` channel sends it. */
export type RunEvent =
  | { type: 'resultStart'; resultIndex: number; columns: ColumnInfo[] }
  | { type: 'rows'; resultIndex: number; rows: Cell[][] }
  | { type: 'resultEnd'; resultIndex: number; rowCount: number; more: boolean }
  | { type: 'message'; text: string }
  | { type: 'error'; message: string; code: string | null; offset: number | null }
  | { type: 'done'; elapsedMs: number; inTransaction: boolean; cancelled: boolean };

export interface ResultSet {
  columns: ColumnInfo[];
  rows: Cell[][];
  rowCount: number;
  /** The cursor is still open, so Fetch more can continue it. */
  more: boolean;
  /** `resultEnd` has arrived; until then rows are still streaming in. */
  ended: boolean;
}

export interface RunError {
  message: string;
  code: string | null;
  /** Character offset into the submitted script. */
  offset: number | null;
}

export interface DoneInfo {
  elapsedMs: number;
  inTransaction: boolean;
  cancelled: boolean;
}

export interface RunState {
  results: ResultSet[];
  messages: string[];
  error: RunError | null;
  done: DoneInfo | null;
}

export function newRunState(): RunState {
  return { results: [], messages: [], error: null, done: null };
}

/**
 * Folds one event into `state` in place. It mutates because a result can hold 100,000 rows that
 * arrive 200 at a time, and copying them per batch would be quadratic. Rows for a result that
 * has not started are dropped, since without its columns they could not be shown.
 */
export function applyRunEvent(state: RunState, event: RunEvent): RunState {
  switch (event.type) {
    case 'resultStart':
      state.results[event.resultIndex] = {
        columns: event.columns,
        rows: [],
        rowCount: 0,
        more: false,
        ended: false,
      };
      break;
    case 'rows': {
      const result = state.results[event.resultIndex];
      if (!result) break;
      for (const row of event.rows) result.rows.push(row);
      result.rowCount = result.rows.length;
      result.ended = false;
      break;
    }
    case 'resultEnd': {
      const result = state.results[event.resultIndex];
      if (!result) break;
      result.rowCount = event.rowCount;
      result.more = event.more;
      result.ended = true;
      break;
    }
    case 'message':
      state.messages.push(event.text);
      break;
    case 'error':
      // A script stops at its first error, so a later one would only repeat it.
      state.error ??= { message: event.message, code: event.code, offset: event.offset };
      break;
    case 'done':
      state.done = {
        elapsedMs: event.elapsedMs,
        inTransaction: event.inTransaction,
        cancelled: event.cancelled,
      };
      break;
  }
  return state;
}

// ---- Result shaping ------------------------------------------------------------------------

/** A cell as plain text: a cut value shows its kept part, and NULL is an empty string. */
export function cellText(cell: Cell): string {
  if (cell === null) return '';
  if (typeof cell === 'object') return cell.cut;
  return String(cell);
}

/** Column names as object keys: an empty name becomes `columnN`, a repeat gets `_2`, `_3`, and so on. */
function columnKeys(columns: ColumnInfo[]): string[] {
  const used = new Set<string>();
  return columns.map((col, i) => {
    const base = col.name === '' ? `column${i + 1}` : col.name;
    let key = base;
    for (let n = 2; used.has(key); n++) key = `${base}_${n}`;
    used.add(key);
    return key;
  });
}

/**
 * The result as an array of objects keyed by column name. JSON columns are parsed when their
 * text parses (a cut value never does, so it stays the text it has).
 */
export function toJsonView(
  result: Pick<ResultSet, 'columns' | 'rows'>,
): Record<string, unknown>[] {
  const keys = columnKeys(result.columns);
  return result.rows.map((row) => {
    const obj: Record<string, unknown> = {};
    result.columns.forEach((col, i) => {
      const cell = row[i] ?? null;
      let value: unknown = cell !== null && typeof cell === 'object' ? cell.cut : cell;
      if (col.json && typeof cell === 'string') {
        try {
          value = JSON.parse(cell);
        } catch {
          // Not valid JSON after all; show the text.
        }
      }
      obj[keys[i]] = value;
    });
    return obj;
  });
}

/** An inclusive cell range of the grid; either corner may come first. */
export interface CellRange {
  row0: number;
  col0: number;
  row1: number;
  col1: number;
}

// Fields holding a tab, line break, or quote are quoted the way spreadsheets read them back.
function tsvField(text: string): string {
  return /[\t\r\n"]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
}

/** The range as tab-separated text, which pastes into a spreadsheet; headers add a first line. */
export function toTsv(
  result: Pick<ResultSet, 'columns' | 'rows'>,
  range: CellRange,
  withHeaders: boolean,
): string {
  const cols = result.columns.length;
  const r0 = Math.max(0, Math.min(range.row0, range.row1));
  const r1 = Math.min(result.rows.length - 1, Math.max(range.row0, range.row1));
  const c0 = Math.max(0, Math.min(range.col0, range.col1));
  const c1 = Math.min(cols - 1, Math.max(range.col0, range.col1));
  if (c0 > c1) return '';
  const lines: string[] = [];
  if (withHeaders) {
    lines.push(result.columns.slice(c0, c1 + 1).map((c) => tsvField(c.name)).join('\t'));
  }
  for (let r = r0; r <= r1; r++) {
    const row = result.rows[r];
    const fields: string[] = [];
    for (let c = c0; c <= c1; c++) fields.push(tsvField(cellText(row[c] ?? null)));
    lines.push(fields.join('\t'));
  }
  return lines.join('\n');
}

function elapsedText(ms: number): string {
  return ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1)} s`;
}

/**
 * "1,000 rows, more available · 132 ms"; the time is left out while a run is still going. With a
 * row filter active, `shown` is how many rows it keeps, and the text leads with "12 of 1,000 rows match".
 */
export function footerText(
  result: Pick<ResultSet, 'rows' | 'rowCount' | 'more' | 'ended'>,
  elapsedMs: number | null,
  shown: number | null = null,
): string {
  const n = result.ended ? result.rowCount : result.rows.length;
  const rows = `${n.toLocaleString('en-US')} ${n === 1 ? 'row' : 'rows'}`;
  let text = shown === null ? rows : `${shown.toLocaleString('en-US')} of ${rows} ${shown === 1 ? 'matches' : 'match'}`;
  if (result.more) text += ', more available';
  if (elapsedMs !== null) text += ` · ${elapsedText(elapsedMs)}`;
  return text;
}
