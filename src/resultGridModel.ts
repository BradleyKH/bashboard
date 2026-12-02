// Result grid model (docs/design/database.md section 4.33): virtualization windows, range
// normalization, local sort, and column sizing for the Database pane's grid. Pure, no DOM.

import { cellText, type Cell, type CellRange, type ColumnInfo } from './databaseModel';

/** A half-open index window: items `start` up to but not including `end`. */
export interface IndexWindow {
  start: number;
  end: number;
}

/**
 * The rows to draw for a fixed row height: those intersecting the viewport, widened by
 * `overscan` rows on each side so a fast scroll does not show blank space before the next frame.
 */
export function visibleRows(
  scrollTop: number,
  viewportHeight: number,
  rowHeight: number,
  rowCount: number,
  overscan: number,
): IndexWindow {
  if (rowCount <= 0 || rowHeight <= 0) return { start: 0, end: 0 };
  const top = Math.max(0, scrollTop);
  const first = Math.floor(top / rowHeight);
  const last = Math.ceil((top + Math.max(0, viewportHeight)) / rowHeight);
  return {
    start: Math.max(0, Math.min(rowCount, first - overscan)),
    end: Math.max(0, Math.min(rowCount, last + overscan)),
  };
}

/** Each column's left edge, plus the total width as a final entry. */
export function columnOffsets(widths: readonly number[]): number[] {
  const offsets = new Array<number>(widths.length + 1);
  offsets[0] = 0;
  for (let i = 0; i < widths.length; i++) offsets[i + 1] = offsets[i] + widths[i];
  return offsets;
}

/** The column holding x (in content coordinates), clamped to the first and last column. */
export function columnAt(offsets: readonly number[], x: number): number {
  const count = offsets.length - 1;
  if (count <= 0) return 0;
  let lo = 0;
  let hi = count - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (offsets[mid] <= x) lo = mid;
    else hi = mid - 1;
  }
  return lo;
}

/** The columns to draw, from `columnOffsets`, widened by `overscan` columns on each side. */
export function visibleColumns(
  offsets: readonly number[],
  scrollLeft: number,
  viewportWidth: number,
  overscan: number,
): IndexWindow {
  const count = offsets.length - 1;
  if (count <= 0) return { start: 0, end: 0 };
  const left = Math.max(0, scrollLeft);
  const first = columnAt(offsets, left);
  const last = columnAt(offsets, left + Math.max(0, viewportWidth));
  return {
    start: Math.max(0, first - overscan),
    end: Math.min(count, last + 1 + overscan),
  };
}

/** The range with row0 <= row1 and col0 <= col1. */
export function normalizeRange(range: CellRange): CellRange {
  return {
    row0: Math.min(range.row0, range.row1),
    col0: Math.min(range.col0, range.col1),
    row1: Math.max(range.row0, range.row1),
    col1: Math.max(range.col0, range.col1),
  };
}

export function rangeContains(range: CellRange, row: number, col: number): boolean {
  const r = normalizeRange(range);
  return row >= r.row0 && row <= r.row1 && col >= r.col0 && col <= r.col1;
}

export type SortDirection = 'asc' | 'desc';

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });

// Mixed-type columns (SQLite allows them) group by type: booleans, numbers, then text.
function typeRank(cell: Exclude<Cell, null>): number {
  if (typeof cell === 'boolean') return 0;
  if (typeof cell === 'number') return 1;
  return 2;
}

/** Compares two non-null cells; text compares numeric-aware, so "item2" sorts before "item10". */
export function compareCells(a: Exclude<Cell, null>, b: Exclude<Cell, null>): number {
  const ra = typeRank(a);
  const rb = typeRank(b);
  if (ra !== rb) return ra - rb;
  if (typeof a === 'number' && typeof b === 'number') return a - b;
  if (typeof a === 'boolean' && typeof b === 'boolean') return Number(a) - Number(b);
  return collator.compare(cellText(a), cellText(b));
}

/**
 * The display-to-source row map for sorting `rows` on column `col`: entry i is the arrival index
 * of the row shown at position i. NULLs go last in both directions, and ties keep arrival order.
 */
export function sortOrder(rows: readonly Cell[][], col: number, direction: SortDirection): number[] {
  const order = rows.map((_, i) => i);
  const sign = direction === 'asc' ? 1 : -1;
  order.sort((i, j) => {
    const a = rows[i][col] ?? null;
    const b = rows[j][col] ?? null;
    if (a === null || b === null) {
      if (a === b) return i - j;
      return a === null ? 1 : -1;
    }
    return sign * compareCells(a, b) || i - j;
  });
  return order;
}

/**
 * Narrows a display order to the rows with a cell whose text contains `text`, ignoring case.
 * `order` is the arrival indices in display order (the identity, or `sortOrder`'s), and the result
 * keeps that order. NULL never matches, a cut value matches on its kept text, and blank text keeps
 * every row.
 */
export function filterOrder(rows: readonly Cell[][], order: readonly number[], text: string): number[] {
  if (text.trim() === '') return order.slice();
  const needle = text.toLowerCase();
  return order.filter((i) => rows[i].some((cell) => cell !== null && cellText(cell).toLowerCase().includes(needle)));
}

/** The next state of a header click: ascending, then descending, then arrival order. */
export function nextSort(
  current: { col: number; direction: SortDirection } | null,
  col: number,
): { col: number; direction: SortDirection } | null {
  if (!current || current.col !== col) return { col, direction: 'asc' };
  if (current.direction === 'asc') return { col, direction: 'desc' };
  return null;
}

const NUMERIC_TYPE = /int|numeric|decimal|real|double|float|money|serial|number/i;

/**
 * Whether the column's values align right: numbers always, and text from numeric types, since
 * big integers and decimals arrive as strings to keep their precision.
 */
export function alignsRight(cell: Cell, column: ColumnInfo): boolean {
  if (typeof cell === 'number') return true;
  return typeof cell === 'string' && NUMERIC_TYPE.test(column.typeName);
}

export const MIN_COLUMN_WIDTH = 48;
const MAX_INITIAL_WIDTH = 320;
const CHAR_WIDTH = 7;
export const CELL_PADDING = 16;

/**
 * A starting width from the header text and the first rows' values, capped so one long value
 * does not push every other column off screen.
 */
export function initialColumnWidth(column: ColumnInfo, sample: readonly Cell[]): number {
  let chars = Math.max(column.name.length, column.typeName.length);
  for (const cell of sample) {
    const len = cell === null ? 4 : cellText(cell).length;
    if (len > chars) chars = len;
  }
  return Math.max(MIN_COLUMN_WIDTH, Math.min(MAX_INITIAL_WIDTH, chars * CHAR_WIDTH + CELL_PADDING));
}

/** Clamps a cell position to the grid; null when the grid has no rows or no columns. */
export function clampCell(
  row: number,
  col: number,
  rowCount: number,
  colCount: number,
): { row: number; col: number } | null {
  if (rowCount <= 0 || colCount <= 0) return null;
  return {
    row: Math.max(0, Math.min(rowCount - 1, row)),
    col: Math.max(0, Math.min(colCount - 1, col)),
  };
}

/** The text for the cell viewer: JSON pretty-printed when it parses, otherwise as given. */
export function viewerText(text: string, json: boolean): { text: string; pretty: boolean } {
  const trimmed = text.trimStart();
  if (json || trimmed.startsWith('{') || trimmed.startsWith('[')) {
    try {
      return { text: JSON.stringify(JSON.parse(text), null, 2), pretty: true };
    } catch {
      // Not JSON after all.
    }
  }
  return { text, pretty: false };
}
