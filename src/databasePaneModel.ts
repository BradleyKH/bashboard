// Pure parts of the Database pane (docs/design/database.md section 4.33): which database a schema
// level reads from, the database picker's choices, Fetch all's limit, the INSERT export's table,
// the write confirmation options, and where a generated query goes in the editor. No DOM.

import type { Connection, Engine } from './connectionsModel';
import { authFailedDetail, type ExportFormat, type SchemaNode } from './databaseApi';
import type { ConfirmOptions } from './writeClassifier';

/** Below this width the pane hides the tree behind its toolbar button. */
export const NARROW_PANE_WIDTH = 560;

/** The schema tree's width in px before any drag, and the narrowest a drag or a saved width leaves it. */
export const DEFAULT_TREE_WIDTH = 220;
export const MIN_TREE_WIDTH = 120;

/** A saved or dragged tree width, whole px; anything not a finite number is the default. */
export function clampTreeWidth(width: unknown): number {
  if (typeof width !== 'number' || !Number.isFinite(width)) return DEFAULT_TREE_WIDTH;
  return Math.max(MIN_TREE_WIDTH, Math.round(width));
}

/** A clipboard export past this many rows asks first. */
export const CLIPBOARD_CONFIRM_ROWS = 1000;

export const EXPORT_FORMATS: ReadonlyArray<{ format: ExportFormat; label: string }> = [
  { format: 'csv', label: 'CSV' },
  { format: 'json', label: 'JSON' },
  { format: 'markdown', label: 'Markdown' },
  { format: 'insert', label: 'SQL INSERT' },
];

export function formatLabel(format: ExportFormat): string {
  return EXPORT_FORMATS.find((f) => f.format === format)?.label ?? format;
}

/**
 * The `database` argument of `dbSchema` for a tree level. On the server engines a node's path
 * starts with its database, and each database has a metadata session of its own; SQLite paths
 * start with a folder or an attached database's name, which its one session already sees.
 */
export function schemaDatabaseArg(engine: Engine, path: readonly string[]): string | null {
  if (engine === 'sqlite' || path.length === 0) return null;
  return path[0];
}

/** The databases among the tree's root nodes. */
export function databaseNames(nodes: readonly SchemaNode[]): string[] {
  return nodes.filter((n) => n.kind === 'database').map((n) => n.name);
}

/** The picker's list: the server's, with the current database first when the login cannot list it. */
export function databaseChoices(names: readonly string[], current: string | null): string[] {
  if (!current || names.includes(current)) return [...names];
  return [current, ...names];
}

/**
 * How picking another database takes effect: a Postgres connection serves one database, so the
 * pane reconnects; SQL Server and MySQL run `USE` on the open session; SQLite has nothing to pick.
 */
export function databaseSwitch(engine: Engine): 'reconnect' | 'use' | null {
  if (engine === 'postgres') return 'reconnect';
  if (engine === 'sqlserver' || engine === 'mysql') return 'use';
  return null;
}

/** Rows Fetch all asks for: up to `database.maxRows` in all, so none once the result holds that many. */
export function fetchAllLimit(maxRows: number, rowCount: number): number {
  return Math.max(0, Math.floor(maxRows) - rowCount);
}

/**
 * Whether Save all rows to file is offered: the cursor is open, and the core still keeps every row
 * read. Rows streamed past `database.maxRows` are not kept, so an export of such a result is refused.
 */
export function canExportAll(more: boolean, rowCount: number, maxRows: number): boolean {
  return more && rowCount <= Math.floor(maxRows);
}

/** The footer while Save all rows to file runs, from the rows written so far. */
export function exportingText(rows: number): string {
  return `Exporting ${rows.toLocaleString()} ${rows === 1 ? 'row' : 'rows'}…`;
}

/**
 * The INSERT export's target from the tree's last Select top, unquoted as `schema.table`: the
 * core splits it on `.` and quotes each part for the engine. Null gives the core's default.
 */
export function insertTableName(browsed: { schema: string | null; table: string } | null): string | null {
  if (!browsed) return null;
  return browsed.schema ? `${browsed.schema}.${browsed.table}` : browsed.table;
}

export function confirmOptionsFor(conn: Pick<Connection, 'tag' | 'readOnly'>, confirmWrites: boolean): ConfirmOptions {
  // sqlServerReadOnly only counts on a SQL Server dialect; the classifier checks that itself.
  return { prod: conn.tag === 'prod', sqlServerReadOnly: conn.readOnly, confirmWrites };
}

export function clipboardNeedsConfirm(toFile: boolean, rows: number): boolean {
  return !toFile && rows > CLIPBOARD_CONFIRM_ROWS;
}

/** Where a generated query goes: replacing a blank editor, else after the text on a paragraph of its own. */
export interface AppendPlan {
  from: number;
  to: number;
  insert: string;
  /** Where the query starts in the edited text. */
  start: number;
}

export function appendPlan(doc: string, sql: string): AppendPlan {
  if (doc.trim() === '') return { from: 0, to: doc.length, insert: sql, start: 0 };
  const sep = doc.endsWith('\n\n') ? '' : doc.endsWith('\n') ? '\n' : '\n\n';
  return { from: doc.length, to: doc.length, insert: sep + sql, start: doc.length + sep.length };
}

/** The generated query as the editor shows it: terminated, so a later statement after it splits off. */
export function generatedStatement(sql: string): string {
  const trimmed = sql.trim();
  return trimmed.endsWith(';') ? trimmed : `${trimmed};`;
}

/** Whether the tree, hidden by the user's choice or a narrow pane, shows; `peek` is the button's override while narrow. */
export function treeVisible(collapsed: boolean, narrow: boolean, peek: boolean): boolean {
  return narrow ? peek : !collapsed;
}

/**
 * The error line of the password prompt for a `dbConnect` rejection: the server's message for a
 * refused password (a stock line when it gave none), null when no password was given yet.
 */
export function passwordPromptError(e: unknown): string | null {
  const detail = authFailedDetail(e);
  if (detail === null) return null;
  return detail || 'The server refused the password.';
}
