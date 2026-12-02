// The row viewer's shaping (docs/design/database.md section 4.33): one result row as a vertical
// list of fields, and as the JSON object Copy as JSON puts on the clipboard. Pure, no DOM.

import { cellText, toJsonView, type Cell, type ColumnInfo } from './databaseModel';

export interface RowField {
  name: string;
  typeName: string;
  /** The value as text; a cut value keeps its kept part, and NULL is an empty string. */
  text: string;
  isNull: boolean;
  /** An empty string, which the view draws as a pair of quotes so it does not read as missing. */
  isEmpty: boolean;
  /** The value was cut for size, so `text` is only its start. */
  cut: boolean;
}

/** One field per column, in column order; a row shorter than the columns reads as NULLs. */
export function rowFields(columns: ColumnInfo[], row: Cell[]): RowField[] {
  return columns.map((col, i) => {
    const cell = row[i] ?? null;
    const text = cellText(cell);
    return {
      name: col.name,
      typeName: col.typeName,
      text,
      isNull: cell === null,
      isEmpty: cell !== null && text === '',
      cut: cell !== null && typeof cell === 'object',
    };
  });
}

/**
 * The row as a pretty-printed JSON object. Keys and value handling come from `toJsonView`, so
 * this matches the pane's JSON view for the same row, including `_2` suffixes on repeated names.
 */
export function rowJson(columns: ColumnInfo[], row: Cell[]): string {
  return JSON.stringify(toJsonView({ columns, rows: [row] })[0], null, 2);
}
