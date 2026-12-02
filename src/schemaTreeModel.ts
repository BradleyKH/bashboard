// The Database pane's schema tree without the DOM (docs/design/database.md section 4.33): the
// loaded levels and expansion, filtering, the flattened visible rows, keyboard moves, and how a
// node's path becomes a quoted name and a completion schema. Pure.
//
// A node's `path` is not a SQL name. It starts with the database for the server engines and holds
// a folder segment ("Tables", "Views", ...) before each object, so `[db, schema, 'Tables', t]`
// for Postgres and SQL Server, `[db, 'Tables', t]` for MySQL (whose databases are its schemas),
// and `['Tables', t]` or `[attached, 'Tables', t]` for SQLite. The helpers here peel those off;
// nothing passes a `path` straight to `qualifiedName`.

import type { SchemaKind, SchemaNode } from './databaseApi';
import { qualifiedName, quoteIdent, type Dialect } from './sqlDialect';

/** The key of the root level, whose children `load([])` returns. */
export const ROOT_KEY = '[]';

/** A node's identity in the tree. JSON, so a name holding any character cannot collide. */
export function pathKey(path: readonly string[]): string {
  return JSON.stringify(path);
}

/** The loaded levels (children by parent key) and which nodes are expanded. */
export interface TreeState {
  children: Map<string, SchemaNode[]>;
  open: Set<string>;
}

export function newTreeState(): TreeState {
  return { children: new Map(), open: new Set() };
}

/** One visible row; `status` is set on an open node with nothing to show under it. */
export interface TreeRow {
  key: string;
  node: SchemaNode;
  depth: number;
  open: boolean;
  status: 'loading' | 'empty' | null;
}

/** Case-insensitive substring match; a blank filter matches everything. */
export function nameMatches(name: string, filter: string): boolean {
  const f = filter.trim().toLowerCase();
  return f === '' || name.toLowerCase().includes(f);
}

/** Whether `node` or anything loaded under it matches `filter`. */
function subtreeMatches(state: TreeState, node: SchemaNode, filter: string): boolean {
  if (nameMatches(node.name, filter)) return true;
  const kids = state.children.get(pathKey(node.path));
  return kids !== undefined && kids.some((kid) => subtreeMatches(state, kid, filter));
}

/**
 * The rows to draw, depth first. A filter keeps the nodes whose names match at the levels loaded
 * so far, plus their ancestors, which show open so a match is never hidden under a collapsed
 * node; the filter never loads anything.
 */
export function visibleRows(
  state: TreeState,
  filter: string,
  loading: ReadonlySet<string> = new Set(),
): TreeRow[] {
  const filtering = filter.trim() !== '';
  const rows: TreeRow[] = [];

  const walk = (nodes: SchemaNode[], depth: number): void => {
    for (const node of nodes) {
      if (filtering && !subtreeMatches(state, node, filter)) continue;
      const key = pathKey(node.path);
      const kids = state.children.get(key);
      const shown = kids === undefined ? [] : filtering ? kids.filter((k) => subtreeMatches(state, k, filter)) : kids;
      // With a filter, a node opens only for what matches under it; its own open flag is ignored.
      const open = node.expandable && kids !== undefined && (filtering ? shown.length > 0 : state.open.has(key));
      let status: TreeRow['status'] = null;
      if (!filtering && node.expandable && state.open.has(key)) {
        if (kids === undefined) status = loading.has(key) ? 'loading' : null;
        else if (kids.length === 0) status = 'empty';
      }
      rows.push({ key, node, depth, open, status });
      if (open) walk(shown, depth + 1);
    }
  };

  walk(state.children.get(ROOT_KEY) ?? [], 0);
  return rows;
}

/** Keys of every node reachable from the root through loaded levels. */
export function reachableKeys(state: TreeState): Set<string> {
  const seen = new Set<string>([ROOT_KEY]);
  const walk = (key: string): void => {
    for (const node of state.children.get(key) ?? []) {
      const childKey = pathKey(node.path);
      if (seen.has(childKey)) continue;
      seen.add(childKey);
      walk(childKey);
    }
  };
  walk(ROOT_KEY);
  return seen;
}

/** Forgets levels and expansion for nodes a reload dropped, so a new node of the same name starts closed. */
export function pruneState(state: TreeState): void {
  const live = reachableKeys(state);
  for (const key of [...state.children.keys()]) if (!live.has(key)) state.children.delete(key);
  for (const key of [...state.open]) if (!live.has(key)) state.open.delete(key);
}

export type NavKey = 'ArrowDown' | 'ArrowUp' | 'Home' | 'End';

/** The key of the row `key` moves the cursor to; the first row when there is no cursor yet. */
export function stepKey(rows: readonly TreeRow[], cursor: string | null, key: NavKey): string | null {
  if (rows.length === 0) return null;
  if (key === 'Home') return rows[0].key;
  if (key === 'End') return rows[rows.length - 1].key;
  const at = rows.findIndex((r) => r.key === cursor);
  if (at < 0) return key === 'ArrowDown' ? rows[0].key : rows[rows.length - 1].key;
  const next = Math.max(0, Math.min(rows.length - 1, at + (key === 'ArrowDown' ? 1 : -1)));
  return rows[next].key;
}

export type TreeMove = { type: 'move'; key: string } | { type: 'expand' | 'collapse'; key: string };

/**
 * What Right or Left does at the cursor: Right expands a closed node, else moves to its first
 * child; Left collapses an open node, else moves to the parent row. Null when nothing applies.
 */
export function treeArrow(rows: readonly TreeRow[], cursor: string | null, key: 'ArrowRight' | 'ArrowLeft'): TreeMove | null {
  const at = rows.findIndex((r) => r.key === cursor);
  if (at < 0) return null;
  const row = rows[at];
  if (key === 'ArrowRight') {
    if (!row.node.expandable) return null;
    if (!row.open) return { type: 'expand', key: row.key };
    const next = rows[at + 1];
    return next && next.depth > row.depth ? { type: 'move', key: next.key } : null;
  }
  if (row.open) return { type: 'collapse', key: row.key };
  for (let i = at - 1; i >= 0; i--) {
    if (rows[i].depth < row.depth) return { type: 'move', key: rows[i].key };
  }
  return null;
}

/** What a node is called in SQL: its schema (null when the default or none) and its own name. */
export interface NodeRef {
  schema: string | null;
  name: string;
}

const NAMED_OBJECTS: readonly SchemaKind[] = ['table', 'view', 'matview', 'function', 'procedure'];
const TABLE_LIKE: readonly SchemaKind[] = ['table', 'view', 'matview'];

export function isNamedObject(kind: SchemaKind): boolean {
  return NAMED_OBJECTS.includes(kind);
}

/** Tables and views, the nodes that can be browsed, counted, and given columns for completion. */
export function isTableLike(kind: SchemaKind): boolean {
  return TABLE_LIKE.includes(kind);
}

/**
 * The schema and name of a table, view, function, or procedure node: the path minus its folder
 * segment and, for the server engines, the database root. SQLite's `main` is the default and
 * leaves the schema null; an attached database stands in as the schema.
 */
export function refOf(node: SchemaNode, dialect: Dialect): NodeRef | null {
  if (!isNamedObject(node.kind) || node.path.length < 2) return null;
  const owner = node.path.slice(0, -2);
  // The server engines put the database first, so [db, schema] leaves the schema last either way,
  // and MySQL's [db] leaves the database, which is its schema.
  const last = owner.length > 0 ? owner[owner.length - 1] : null;
  const schema = dialect === 'sqlite' && last === 'main' ? null : last;
  return { schema, name: node.name };
}

/** The database a node sits under, for the server engines; null for SQLite or a root-level node. */
export function databaseOf(node: SchemaNode, dialect: Dialect): string | null {
  if (dialect === 'sqlite') return null;
  return node.kind === 'database' ? node.name : (node.path[0] ?? null);
}

/** The quoted, qualified name that goes into the editor for a node; null for nodes that are not names. */
export function insertText(node: SchemaNode, dialect: Dialect): string | null {
  if (node.kind === 'column') return quoteIdent(dialect, node.name);
  const ref = refOf(node, dialect);
  if (!ref) return null;
  return qualifiedName(dialect, ref.schema ? [ref.schema, ref.name] : [ref.name]);
}

/**
 * The schema that needs no qualifier in a query, so its tables complete by bare name. MySQL's is
 * the active database, which `USE` sets.
 */
function defaultSchema(dialect: Dialect, activeDatabase: string | null): string | null {
  if (dialect === 'mysql') return activeDatabase;
  return dialect === 'postgres' ? 'public' : dialect === 'sqlserver' ? 'dbo' : null;
}

/**
 * Loaded tables and their loaded columns, in the shape the editor's completion takes. A table in
 * a non-default schema is keyed `schema.table`, which CodeMirror completes after the dot. A table
 * whose columns are not loaded yet is listed with none, so its name still completes. On the
 * server engines only the active database's tables count, since another expanded database would
 * offer names the connection cannot query; with no active database every loaded table does.
 */
export function loadedTables(
  state: TreeState,
  dialect: Dialect,
  activeDatabase: string | null,
): Record<string, string[]> {
  const tables: Record<string, string[]> = {};
  const bare = defaultSchema(dialect, activeDatabase);
  for (const nodes of state.children.values()) {
    for (const node of nodes) {
      if (!isTableLike(node.kind)) continue;
      if (activeDatabase !== null && dialect !== 'sqlite' && databaseOf(node, dialect) !== activeDatabase) continue;
      const ref = refOf(node, dialect);
      if (!ref) continue;
      const key = ref.schema && ref.schema !== bare ? `${ref.schema}.${ref.name}` : ref.name;
      const columns = (state.children.get(pathKey(node.path)) ?? []).filter((c) => c.kind === 'column');
      tables[key] = columns.map((c) => c.name);
    }
  }
  return tables;
}

/** The short chip drawn before a node's name, with the word for its tooltip. */
export function kindBadge(kind: SchemaKind): { text: string; label: string } {
  switch (kind) {
    case 'database':
      return { text: 'DB', label: 'Database' };
    case 'schema':
      return { text: 'SC', label: 'Schema' };
    case 'folder':
      return { text: '', label: 'Folder' };
    case 'table':
      return { text: 'T', label: 'Table' };
    case 'view':
      return { text: 'V', label: 'View' };
    case 'matview':
      return { text: 'MV', label: 'Materialized view' };
    case 'function':
      return { text: 'fn', label: 'Function' };
    case 'procedure':
      return { text: 'P', label: 'Procedure' };
    case 'column':
      return { text: '', label: 'Column' };
    case 'index':
      return { text: 'IX', label: 'Index' };
  }
}

/** A column's tooltip: type, key, and nullability, as far as the engine reported them. */
export function columnTitle(node: SchemaNode): string {
  const parts = [node.detail ?? ''];
  if (node.primaryKey) parts.push('primary key');
  if (node.nullable === false) parts.push('not null');
  else if (node.nullable === true) parts.push('nullable');
  return parts.filter((p) => p !== '').join(', ');
}
