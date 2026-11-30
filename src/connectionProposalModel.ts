// The pure half of the page's handling of a proposed connection (`bb db add`, `bb db import`;
// docs/design/proposals/database-pane.md, "Connection strings, later" and "Repo config
// discovery, later"): turning the core's wire shape into the dialog's types and finding the saved
// connection a proposal would update. No DOM, no Tauri.
import { newConnectionId, parseConnections, samePath, defaultPort, type Connection } from './connectionsModel';
import { platformOs, type Os } from './platform';

/** A proposal ready for the dialog: the draft is a full `Connection`, and there is never a password. */
export interface NormalizedProposal {
  /** Empty for a candidate the core is not holding (a scan listed without registering). */
  proposalId: string;
  draft: Connection;
  passwordFound: boolean;
  ignored: string[];
  source?: string;
  engineGuessed: boolean;
}

/** Placeholder only for the parse; a proposal without a name opens with the Name field empty. */
const UNNAMED = 'unnamed';

/**
 * Runs the core's draft through the connections.json parser: the core leaves out false and empty
 * fields, which `Connection` requires. Null when the draft does not name an engine and a host or
 * file, since the dialog cannot show it.
 */
export function normalizeDraft(wire: unknown): Connection | null {
  if (typeof wire !== 'object' || wire === null || Array.isArray(wire)) return null;
  const w = wire as Record<string, unknown>;
  const named = typeof w.name === 'string' && w.name.trim() !== '';
  const id = typeof w.id === 'string' && w.id !== '' ? w.id : newConnectionId();
  const conn = parseConnections({ connections: [{ ...w, id, name: named ? w.name : UNNAMED }] }).connections[0];
  if (!conn) return null;
  if (!named) conn.name = '';
  return conn;
}

/** The event's or the pending command's entry, or null when its draft cannot be shown. */
export function normalizeProposal(wire: unknown): NormalizedProposal | null {
  if (typeof wire !== 'object' || wire === null) return null;
  const w = wire as Record<string, unknown>;
  const draft = normalizeDraft(w.draft);
  if (!draft) return null;
  const ignored = Array.isArray(w.ignored) ? w.ignored.filter((s): s is string => typeof s === 'string') : [];
  const out: NormalizedProposal = {
    proposalId: typeof w.proposalId === 'string' ? w.proposalId : '',
    draft,
    passwordFound: w.passwordFound === true,
    ignored,
    engineGuessed: w.engineGuessed === true,
  };
  if (typeof w.source === 'string' && w.source !== '') out.source = w.source;
  return out;
}

/**
 * The saved connection that `draft` would duplicate: the same engine and the same host, port,
 * database, and user (host compared without case), or for SQLite the same file. The first match
 * wins; the dialog then offers Update in place of Add.
 */
export function matchSaved(
  draft: Connection,
  saved: readonly Connection[],
  os: Os = platformOs(),
): Connection | null {
  const port = (c: Connection): number | undefined => c.port ?? defaultPort(c.engine);
  for (const c of saved) {
    if (c.engine !== draft.engine) continue;
    if (draft.engine === 'sqlite') {
      if (c.path && draft.path && samePath(c.path, draft.path, os)) return c;
      continue;
    }
    if ((c.host ?? '').toLowerCase() !== (draft.host ?? '').toLowerCase()) continue;
    if (port(c) !== port(draft)) continue;
    if ((c.database ?? '') !== (draft.database ?? '')) continue;
    if ((c.user ?? '') !== (draft.user ?? '')) continue;
    return c;
  }
  return null;
}

/**
 * The record Update shows and saves: where and how to connect comes from the proposal, and what
 * the user set up on the saved connection (name, color, tag, read only, agent access) stays,
 * since a config file knows none of it. The saved connection keeps its id and its choice to keep
 * a password in the credential store.
 */
export function mergeForUpdate(existing: Connection, draft: Connection): Connection {
  const merged: Connection = {
    id: existing.id,
    name: existing.name,
    engine: draft.engine,
    auth: draft.auth,
    savePassword: existing.savePassword || draft.savePassword,
    tls: { ...draft.tls },
    readOnly: existing.readOnly,
    tag: existing.tag,
  };
  if (draft.host !== undefined) merged.host = draft.host;
  if (draft.port !== undefined) merged.port = draft.port;
  if (draft.database !== undefined) merged.database = draft.database;
  if (draft.user !== undefined) merged.user = draft.user;
  if (draft.path !== undefined) merged.path = draft.path;
  if (draft.tokenCommand !== undefined) merged.tokenCommand = [...draft.tokenCommand];
  if (existing.agentAccess === true) merged.agentAccess = true;
  if (existing.color !== undefined) merged.color = existing.color;
  return merged;
}
