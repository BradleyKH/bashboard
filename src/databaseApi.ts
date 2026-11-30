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
}

/** `password` is null to use the stored or remembered one. It never comes back from the core. */
export function dbConnect(
  paneId: string,
  connectionId: string,
  password: string | null,
): Promise<SessionInfo> {
  return invoke<SessionInfo>('db_connect', { paneId, connectionId, password });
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

/** Opens the native file picker for a SQLite database; null when cancelled. */
export function dbPickFile(current: string | null): Promise<string | null> {
  return invoke<string | null>('db_pick_file', { current });
}
