import { Channel, invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type { ConnectionsFile } from './connectionsModel';
import type { RunEvent } from './databaseModel';
import { SaveQueue } from './saveQueue';

const saves = new SaveQueue();

/** The core treats connections.json as opaque JSON here, so the load is unvalidated. */
export function connectionsLoad(): Promise<unknown> {
  return invoke<unknown>('connections_load');
}

export function connectionsSave(file: ConnectionsFile): Promise<void> {
  return saves.run('connections', () => invoke<void>('connections_save', { data: file }));
}

export function onConnectionsChanged(cb: (raw: unknown) => void): Promise<UnlistenFn> {
  return listen<unknown>('connections://changed', (e) => cb(e.payload));
}

/** A pane's saved editor text; an empty string when its file is missing. */
export function queryLoad(id: string): Promise<string> {
  return invoke<string>('query_load', { id });
}

export function querySave(id: string, text: string): Promise<void> {
  return saves.run(`query:${id}`, () => invoke<void>('query_save', { id, text }));
}

export function queryDelete(id: string): Promise<void> {
  return invoke<void>('query_delete', { id });
}

export interface SessionInfo {
  serverVersion: string;
  database: string;
  /** Whether the session really opened read-only, as the connection asked. */
  readOnlyEnforced: boolean;
  inTransaction: boolean;
  /** Whether the engine has a database list to pick from (Postgres and SQL Server). */
  databases: boolean;
}

/** The exact rejection of `dbConnect` when the connection needs a password it does not have. */
export const NEEDS_PASSWORD = 'bashboard:needs-password';

/**
 * The rejection of `dbConnect` when the server refused the password is this prefix, a colon, a
 * space, and the server's message with the password removed. The core has already forgotten any
 * in-memory copy of the password by then.
 */
export const AUTH_FAILED_PREFIX = 'bashboard:auth-failed';

function errorText(e: unknown): string {
  return typeof e === 'string' ? e : e instanceof Error ? e.message : String(e);
}

/** Whether a `dbConnect` rejection means "ask for the password", either none given or a wrong one. */
export function isPasswordError(e: unknown): boolean {
  const text = errorText(e).trim();
  return text === NEEDS_PASSWORD || text.startsWith(AUTH_FAILED_PREFIX);
}

/** The server's message from an auth-failed rejection (empty when it gave none); null for any other error. */
export function authFailedDetail(e: unknown): string | null {
  const text = errorText(e).trim();
  if (!text.startsWith(AUTH_FAILED_PREFIX)) return null;
  return text.slice(AUTH_FAILED_PREFIX.length).replace(/^:\s*/, '');
}

/**
 * `password` is null or absent to use the stored or remembered one; it never comes back from the
 * core. `database` overrides the connection record's database for this session.
 */
export function dbConnect(
  paneId: string,
  connectionId: string,
  password?: string | null,
  database?: string | null,
): Promise<SessionInfo> {
  return invoke<SessionInfo>('db_connect', {
    paneId,
    connectionId,
    password: password ?? null,
    database: database ?? null,
  });
}

export function dbDisconnect(paneId: string): Promise<void> {
  return invoke<void>('db_disconnect', { paneId });
}

/** Runs a script; its events arrive on `onEvent`, and the result is the run id for cancel and fetch more. */
export function dbRun(
  paneId: string,
  sql: string,
  limit: number,
  onEvent: (event: RunEvent) => void,
): Promise<string> {
  const channel = new Channel<RunEvent>();
  channel.onmessage = onEvent;
  return invoke<string>('db_run', { paneId, sql, limit, onEvent: channel });
}

export function dbCancel(runId: string): Promise<void> {
  return invoke<void>('db_cancel', { runId });
}

/** More rows stream over the run's original channel. */
export function dbFetchMore(runId: string, resultIndex: number, limit: number): Promise<void> {
  return invoke<void>('db_fetch_more', { runId, resultIndex, limit });
}

/** A cell's whole value for the cell viewer: `text` is null for SQL NULL, and hex when `binary`. */
export interface CellValue {
  text: string | null;
  binary: boolean;
}

/** The whole value of a cell of the pane's last run; rejects when the core did not keep that cell. */
export function dbCell(
  paneId: string,
  resultIndex: number,
  row: number,
  col: number,
): Promise<CellValue> {
  return invoke<CellValue>('db_cell', { paneId, resultIndex, row, col });
}

/**
 * The exact rejection of `dbSetPassword` on Linux when no keyring answers and file storage was not
 * allowed; ask the user, then call again with `allowFile`.
 */
export const NEEDS_FILE_PERMISSION =
  'no keyring is running; storing the token in a file needs permission';

export function dbSetPassword(
  connectionId: string,
  password: string,
  allowFile = false,
): Promise<void> {
  return invoke<void>('db_set_password', { connectionId, password, allowFile });
}

export function dbClearPassword(connectionId: string): Promise<void> {
  return invoke<void>('db_clear_password', { connectionId });
}

/**
 * Opens the native file picker for a SQLite database, or for any file (a CA bundle) when
 * `any` is true; null when cancelled.
 */
export function dbPickFile(current: string | null, any = false): Promise<string | null> {
  return invoke<string | null>('db_pick_file', { current, any });
}

export type SchemaKind =
  | 'database'
  | 'schema'
  | 'folder'
  | 'table'
  | 'view'
  | 'matview'
  | 'function'
  | 'procedure'
  | 'column'
  | 'index';

/** One node of the schema tree. `path` runs from the root to the node and is what `dbSchema` takes to list its children. */
export interface SchemaNode {
  name: string;
  kind: SchemaKind;
  path: string[];
  expandable: boolean;
  /** A column's type or an index's columns. */
  detail: string | null;
  primaryKey: boolean;
  nullable: boolean | null;
}

/**
 * The children of the node at `path` (`[]` for the root), read on a metadata session of its own
 * per (connection, database), never the pane's session. `database` null uses the connection's.
 */
export function dbSchema(
  connectionId: string,
  database: string | null,
  path: string[],
): Promise<SchemaNode[]> {
  return invoke<SchemaNode[]>('db_schema', { connectionId, database, path });
}

export type ExportFormat = 'csv' | 'json' | 'markdown' | 'insert';

/** `text` is set for the clipboard; `path` for a file (null when the save dialog was cancelled). */
export interface ExportResult {
  text: string | null;
  path: string | null;
  rows: number;
}

/** Exports one result of a run. With `toFile` the core shows the save dialog; `table` names the INSERT target. */
export function dbExport(
  runId: string,
  resultIndex: number,
  format: ExportFormat,
  toFile: boolean,
  table?: string | null,
): Promise<ExportResult> {
  return invoke<ExportResult>('db_export', { runId, resultIndex, format, toFile, table: table ?? null });
}

/** `path` is null when the save dialog was cancelled; `cancelled` when the export was stopped (the partial file is gone). */
export interface ExportAllResult {
  path: string | null;
  rows: number;
  cancelled: boolean;
}

/**
 * Exports a whole result to a file, reading the rest of its open cursor past `database.maxRows`.
 * `onProgress` gets the rows written so far; `dbCancel(runId)` stops it, and the cursor is closed
 * afterward whatever the outcome.
 */
export function dbExportAll(
  runId: string,
  resultIndex: number,
  format: ExportFormat,
  table: string | null | undefined,
  onProgress: (rows: number) => void,
): Promise<ExportAllResult> {
  const channel = new Channel<{ rows: number }>();
  channel.onmessage = (msg) => onProgress(msg.rows);
  return invoke<ExportAllResult>('db_export_all', {
    runId,
    resultIndex,
    format,
    table: table ?? null,
    onProgress: channel,
  });
}

/** Switches a SQL Server pane's database with `USE`; a Postgres pane reconnects instead. */
export function dbUseDatabase(paneId: string, name: string): Promise<void> {
  return invoke<void>('db_use_database', { paneId, name });
}

/**
 * A connection the core proposes (`bb db add`, `bb db import`), as the `db://proposal` event and
 * `dbProposalsPending` carry it. `draft` is a `Connection` without a password, and the core leaves
 * out its false and empty fields, so `normalizeProposal` fills them before the dialog sees it.
 */
export interface Proposal {
  proposalId: string;
  draft: unknown;
  /** The core holds a password it read from the config or the command. */
  passwordFound: boolean;
  /** Settings of the source the parser did not use, for the dialog's "Left out" line. */
  ignored: string[];
  source?: string;
  engineGuessed: boolean;
}

/** One event: a single proposal opens the dialog, several (`bulk`) open the candidate list. */
export interface ProposalEvent {
  proposals: Proposal[];
  bulk: boolean;
}

export function onDbProposal(cb: (ev: ProposalEvent) => void): Promise<UnlistenFn> {
  return listen<ProposalEvent>('db://proposal', (e) => cb(e.payload));
}

/** Proposals a reloaded page missed. */
export function dbProposalsPending(): Promise<Proposal[]> {
  return invoke<Proposal[]>('db_proposals_pending');
}

/**
 * Settles a proposal: `connectionId` is the saved connection, or null when the user cancelled
 * (the core then wipes the password). The core stores a found password as `savePassword` says.
 * On Linux it can reject with `NEEDS_FILE_PERMISSION`; the proposal stays, so ask and call again
 * with `allowFile`.
 */
export function dbProposalSettle(
  proposalId: string,
  connectionId: string | null,
  name: string | null,
  savePassword: boolean,
  allowFile = false,
): Promise<void> {
  return invoke<void>('db_proposal_settle', { proposalId, connectionId, name, savePassword, allowFile });
}

/** Lets the core connect `connectionId` with the proposal's password before it is saved, for Test. */
export function dbProposalAttach(proposalId: string, connectionId?: string): Promise<void> {
  return invoke<void>('db_proposal_attach', { proposalId, connectionId: connectionId ?? null });
}

/**
 * Scans a repo folder for connection strings (appsettings, .NET user secrets, `.env`). The
 * candidates carry no password. With `register` the core holds each as a proposal, with its
 * password, until `dbProposalSettle`; without it nothing is held and `proposalId` is empty.
 */
export function dbImportScan(root: string, register: boolean): Promise<Proposal[]> {
  return invoke<Proposal[]>('db_import_scan', { root, register });
}

/**
 * Holds a connection string typed into the connection dialog as a proposal, its password kept in
 * the core. `engine` decides a keyword string more than one driver could read. Rejects with the
 * parser's message, which names keywords and never values.
 */
export function dbProposeString(input: string, engine: 'postgres' | 'sqlserver' | 'mysql' | null): Promise<Proposal> {
  return invoke<Proposal>('db_propose_string', { input, engine });
}

/** One remembered run of a connection, newest first from `dbHistory`; the core records pane and `bb db query` runs. */
export interface HistoryEntry {
  /** Epoch ms when the run started. */
  at: number;
  source: 'pane' | 'agent';
  /** The text submitted. */
  sql: string;
  database: string | null;
  /** Sum of every result set's row count; null when the run produced no result set. */
  rows: number | null;
  /** The first error's message, cut to 300 characters; null on success. */
  error: string | null;
  elapsedMs: number | null;
  cancelled: boolean;
}

/** The connection's run history, newest first. */
export function dbHistory(connectionId: string): Promise<HistoryEntry[]> {
  return invoke<HistoryEntry[]>('db_history', { connectionId });
}

export function dbHistoryClear(connectionId: string): Promise<void> {
  return invoke<void>('db_history_clear', { connectionId });
}
