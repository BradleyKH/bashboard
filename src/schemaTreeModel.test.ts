import { describe, expect, it } from 'vitest';
import type { SchemaKind, SchemaNode } from './databaseApi';
import {
  columnTitle,
  databaseOf,
  insertText,
  kindBadge,
  loadedTables,
  nameMatches,
  newTreeState,
  pathKey,
  pruneState,
  reachableKeys,
  refOf,
  ROOT_KEY,
  stepKey,
  treeArrow,
  visibleRows,
  type TreeState,
} from './schemaTreeModel';

function node(path: string[], kind: SchemaKind, extra: Partial<SchemaNode> = {}): SchemaNode {
  const expandable = ['database', 'schema', 'folder', 'table', 'view', 'matview'].includes(kind);
  return {
    name: path[path.length - 1],
    kind,
    path,
    expandable,
    detail: null,
    primaryKey: false,
    nullable: null,
    ...extra,
  };
}

function stateOf(levels: Record<string, SchemaNode[]>, open: string[][] = []): TreeState {
  const s = newTreeState();
  for (const [key, nodes] of Object.entries(levels)) s.children.set(key, nodes);
  for (const path of open) s.open.add(pathKey(path));
  return s;
}

// A Postgres tree: db > public > Tables > orders > (id, total), plus a second schema.
const db = node(['app'], 'database');
const pub = node(['app', 'public'], 'schema');
const sales = node(['app', 'sales'], 'schema');
const tables = node(['app', 'public', 'Tables'], 'folder');
const orders = node(['app', 'public', 'Tables', 'orders'], 'table');
const id = node(['app', 'public', 'Tables', 'orders', 'id'], 'column', { detail: 'integer', primaryKey: true, nullable: false });
const total = node(['app', 'public', 'Tables', 'orders', 'total'], 'column', { detail: 'numeric', nullable: true });
const invoices = node(['app', 'sales', 'Tables', 'invoices'], 'table');
const invoiceNo = node(['app', 'sales', 'Tables', 'invoices', 'no'], 'column', { detail: 'text' });

const pgLevels: Record<string, SchemaNode[]> = {
  [ROOT_KEY]: [db],
  [pathKey(db.path)]: [pub, sales],
  [pathKey(pub.path)]: [tables],
  [pathKey(tables.path)]: [orders],
  [pathKey(orders.path)]: [id, total],
  [pathKey(sales.path)]: [node(['app', 'sales', 'Tables'], 'folder')],
  [pathKey(['app', 'sales', 'Tables'])]: [invoices],
  [pathKey(invoices.path)]: [invoiceNo],
};

const allOpen = [db.path, pub.path, tables.path, orders.path, sales.path, ['app', 'sales', 'Tables'], invoices.path];

describe('nameMatches', () => {
  it('ignores case and surrounding blanks', () => {
    expect(nameMatches('Orders', ' ORD ')).toBe(true);
    expect(nameMatches('Orders', 'xyz')).toBe(false);
  });

  it('matches everything for a blank filter', () => {
    expect(nameMatches('anything', '  ')).toBe(true);
  });
});

describe('visibleRows', () => {
  it('shows only the root while nothing is open', () => {
    const rows = visibleRows(stateOf(pgLevels), '');
    expect(rows.map((r) => r.node.name)).toEqual(['app']);
    expect(rows[0].open).toBe(false);
  });

  it('nests open nodes with their depth', () => {
    const rows = visibleRows(stateOf(pgLevels, [db.path, pub.path, tables.path]), '');
    expect(rows.map((r) => [r.node.name, r.depth, r.open])).toEqual([
      ['app', 0, true],
      ['public', 1, true],
      ['Tables', 2, true],
      ['orders', 3, false],
      ['sales', 1, false],
    ]);
  });

  it('treats an open node that has not loaded as closed and reports loading', () => {
    const s = stateOf({ [ROOT_KEY]: [db] }, [db.path]);
    expect(visibleRows(s, '')[0]).toMatchObject({ open: false, status: null });
    expect(visibleRows(s, '', new Set([pathKey(db.path)]))[0]).toMatchObject({ open: false, status: 'loading' });
  });

  it('marks an open node with no children as empty', () => {
    const s = stateOf({ [ROOT_KEY]: [db], [pathKey(db.path)]: [] }, [db.path]);
    expect(visibleRows(s, '')[0]).toMatchObject({ open: true, status: 'empty' });
  });

  it('keeps matches at loaded levels and the ancestors that lead to them, open', () => {
    const rows = visibleRows(stateOf(pgLevels, allOpen), 'INV');
    expect(rows.map((r) => r.node.name)).toEqual(['app', 'sales', 'Tables', 'invoices']);
    expect(rows.every((r) => r.node.name === 'invoices' || r.open)).toBe(true);
  });

  it('opens ancestors of a match even where the user collapsed them', () => {
    const rows = visibleRows(stateOf(pgLevels, []), 'total');
    expect(rows.map((r) => r.node.name)).toEqual(['app', 'public', 'Tables', 'orders', 'total']);
    expect(rows.slice(0, 4).every((r) => r.open)).toBe(true);
  });

  it('does not search levels that have not loaded', () => {
    const unloaded = stateOf({ [ROOT_KEY]: [db], [pathKey(db.path)]: [pub, sales] });
    expect(visibleRows(unloaded, 'orders')).toEqual([]);
  });

  it('hides a matching node whose siblings do not match', () => {
    const rows = visibleRows(stateOf(pgLevels, allOpen), 'orders');
    expect(rows.map((r) => r.node.name)).toEqual(['app', 'public', 'Tables', 'orders']);
  });
});

describe('prune', () => {
  it('finds the keys reachable from the root', () => {
    const live = reachableKeys(stateOf(pgLevels));
    expect(live.has(pathKey(invoices.path))).toBe(true);
    expect(live.has(pathKey(['elsewhere']))).toBe(false);
  });

  it('forgets levels and expansion of nodes a reload dropped', () => {
    const s = stateOf(pgLevels, allOpen);
    s.children.set(pathKey(db.path), [pub]);
    pruneState(s);
    expect(s.children.has(pathKey(sales.path))).toBe(false);
    expect(s.children.has(pathKey(invoices.path))).toBe(false);
    expect(s.open.has(pathKey(sales.path))).toBe(false);
    expect(s.open.has(pathKey(pub.path))).toBe(true);
  });
});

describe('stepKey', () => {
  const rows = visibleRows(stateOf(pgLevels, [db.path]), '');

  it('moves and stops at the ends', () => {
    expect(stepKey(rows, rows[0].key, 'ArrowDown')).toBe(rows[1].key);
    expect(stepKey(rows, rows[0].key, 'ArrowUp')).toBe(rows[0].key);
    expect(stepKey(rows, rows[rows.length - 1].key, 'ArrowDown')).toBe(rows[rows.length - 1].key);
  });

  it('starts from the first row going down and the last going up', () => {
    expect(stepKey(rows, null, 'ArrowDown')).toBe(rows[0].key);
    expect(stepKey(rows, null, 'ArrowUp')).toBe(rows[rows.length - 1].key);
  });

  it('jumps with Home and End and gives null for no rows', () => {
    expect(stepKey(rows, rows[1].key, 'Home')).toBe(rows[0].key);
    expect(stepKey(rows, rows[0].key, 'End')).toBe(rows[rows.length - 1].key);
    expect(stepKey([], null, 'Home')).toBeNull();
  });
});

describe('treeArrow', () => {
  const rows = visibleRows(stateOf(pgLevels, [db.path, pub.path]), '');
  // rows: app, public (open), Tables, sales
  const at = (name: string) => rows.find((r) => r.node.name === name)!.key;

  it('Right expands a closed expandable node', () => {
    expect(treeArrow(rows, at('sales'), 'ArrowRight')).toEqual({ type: 'expand', key: at('sales') });
  });

  it('Right on an open node moves to its first child', () => {
    expect(treeArrow(rows, at('public'), 'ArrowRight')).toEqual({ type: 'move', key: at('Tables') });
  });

  it('Right does nothing on a leaf', () => {
    const leafRows = visibleRows(stateOf(pgLevels, allOpen), '');
    const column = leafRows.find((r) => r.node.name === 'id')!;
    expect(treeArrow(leafRows, column.key, 'ArrowRight')).toBeNull();
  });

  it('Left collapses an open node, else moves to the parent', () => {
    expect(treeArrow(rows, at('public'), 'ArrowLeft')).toEqual({ type: 'collapse', key: at('public') });
    expect(treeArrow(rows, at('Tables'), 'ArrowLeft')).toEqual({ type: 'move', key: at('public') });
    expect(treeArrow(rows, at('app'), 'ArrowLeft')).toEqual({ type: 'collapse', key: at('app') });
  });

  it('Left on a closed top row has nowhere to go', () => {
    const top = visibleRows(stateOf(pgLevels), '');
    expect(treeArrow(top, top[0].key, 'ArrowLeft')).toBeNull();
  });

  it('does nothing without a cursor', () => {
    expect(treeArrow(rows, null, 'ArrowRight')).toBeNull();
  });
});

describe('refOf and insertText', () => {
  it('drops the database and folder segments for Postgres', () => {
    expect(refOf(orders, 'postgres')).toEqual({ schema: 'public', name: 'orders' });
    expect(insertText(orders, 'postgres')).toBe('"public"."orders"');
  });

  it('quotes SQL Server names in brackets', () => {
    const t = node(['master', 'dbo', 'Tables', 'we]ird'], 'table');
    expect(insertText(t, 'sqlserver')).toBe('[dbo].[we]]ird]');
  });

  it('leaves SQLite main unqualified and uses an attached database as the schema', () => {
    expect(refOf(node(['Tables', 't'], 'table'), 'sqlite')).toEqual({ schema: null, name: 't' });
    expect(refOf(node(['other', 'Tables', 'u'], 'table'), 'sqlite')).toEqual({ schema: 'other', name: 'u' });
    expect(refOf(node(['main', 'Views', 'v'], 'view'), 'sqlite')).toEqual({ schema: null, name: 'v' });
    expect(insertText(node(['other', 'Tables', 'u'], 'table'), 'sqlite')).toBe('"other"."u"');
  });

  it('inserts a column by its quoted name alone', () => {
    expect(insertText(id, 'postgres')).toBe('"id"');
  });

  it('gives nothing for nodes that are not names', () => {
    expect(insertText(pub, 'postgres')).toBeNull();
    expect(insertText(tables, 'postgres')).toBeNull();
    expect(insertText(node(['Indexes', 'ix'], 'index'), 'sqlite')).toBeNull();
    expect(refOf(node(['x'], 'table'), 'sqlite')).toBeNull();
  });

  it('names functions and procedures like tables', () => {
    const f = node(['app', 'public', 'Functions', 'now_utc'], 'function');
    expect(insertText(f, 'postgres')).toBe('"public"."now_utc"');
  });
});

describe('MySQL tree paths', () => {
  const shop = node(['shop'], 'database');
  const t = node(['shop', 'Tables', 'order`s'], 'table');
  const fn = node(['shop', 'Functions', 'total'], 'function');
  const proc = node(['shop', 'Procedures', 'p'], 'procedure');
  const col = node(['shop', 'Tables', 'order`s', 'id'], 'column');

  it('takes the database as the qualifier', () => {
    expect(refOf(t, 'mysql')).toEqual({ schema: 'shop', name: 'order`s' });
    expect(refOf(fn, 'mysql')).toEqual({ schema: 'shop', name: 'total' });
    expect(refOf(shop, 'mysql')).toBeNull();
    expect(refOf(node(['Tables', 't'], 'table'), 'mysql')).toEqual({ schema: null, name: 't' });
  });

  it('inserts a backtick-quoted, database-qualified name', () => {
    expect(insertText(t, 'mysql')).toBe('`shop`.`order``s`');
    expect(insertText(proc, 'mysql')).toBe('`shop`.`p`');
    expect(insertText(col, 'mysql')).toBe('`id`');
    expect(insertText(node(['shop', 'Tables'], 'folder'), 'mysql')).toBeNull();
  });

  it('reads the database from the first segment', () => {
    expect(databaseOf(t, 'mysql')).toBe('shop');
    expect(databaseOf(shop, 'mysql')).toBe('shop');
    expect(databaseOf(col, 'mysql')).toBe('shop');
  });

  it('completes the active database by bare name and others by database.table', () => {
    const other = node(['crm', 'Tables', 'leads'], 'table');
    const s = stateOf({
      [pathKey(['shop', 'Tables'])]: [t],
      [pathKey(['crm', 'Tables'])]: [other],
      [pathKey(t.path)]: [col],
    });
    expect(loadedTables(s, 'mysql', 'shop')).toEqual({ 'order`s': ['id'] });
    expect(loadedTables(s, 'mysql', null)).toEqual({ 'shop.order`s': ['id'], 'crm.leads': [] });
  });
});

describe('databaseOf', () => {
  it('is the root segment on the server engines and null for SQLite', () => {
    expect(databaseOf(orders, 'postgres')).toBe('app');
    expect(databaseOf(db, 'sqlserver')).toBe('app');
    expect(databaseOf(node(['Tables', 't'], 'table'), 'sqlite')).toBeNull();
  });
});

describe('loadedTables', () => {
  it('keys the default schema by bare name and others by schema.table, with loaded columns', () => {
    expect(loadedTables(stateOf(pgLevels), 'postgres', null)).toEqual({
      orders: ['id', 'total'],
      'sales.invoices': ['no'],
    });
  });

  it('lists a table whose columns have not loaded with none', () => {
    const s = stateOf({ ...pgLevels });
    s.children.delete(pathKey(orders.path));
    expect(loadedTables(s, 'postgres', null).orders).toEqual([]);
  });

  it('counts only the active database on a server engine', () => {
    const other = node(['other', 'public', 'Tables', 'ghost'], 'table');
    const s = stateOf({ ...pgLevels, [pathKey(['other', 'public', 'Tables'])]: [other] });
    expect(Object.keys(loadedTables(s, 'postgres', 'app')).sort()).toEqual(['orders', 'sales.invoices']);
    expect(Object.keys(loadedTables(s, 'postgres', null))).toContain('ghost');
  });

  it('treats dbo as the bare schema on SQL Server and skips folder rows of columns', () => {
    const t = node(['master', 'dbo', 'Tables', 'users'], 'table');
    const idx = node(['master', 'dbo', 'Tables', 'users', 'Indexes'], 'folder');
    const col = node(['master', 'dbo', 'Tables', 'users', 'email'], 'column');
    const s = stateOf({
      [pathKey(['master', 'dbo', 'Tables'])]: [t],
      [pathKey(t.path)]: [col, idx],
    });
    expect(loadedTables(s, 'sqlserver', 'master')).toEqual({ users: ['email'] });
  });

  it('keys SQLite by bare name, with an attached database as the schema', () => {
    const t = node(['Tables', 't'], 'table');
    const u = node(['other', 'Tables', 'u'], 'table');
    const s = stateOf({
      [pathKey(['Tables'])]: [t],
      [pathKey(['other', 'Tables'])]: [u],
      [pathKey(t.path)]: [node(['Tables', 't', 'a'], 'column')],
    });
    expect(loadedTables(s, 'sqlite', null)).toEqual({ t: ['a'], 'other.u': [] });
  });

  it('is empty before anything loads', () => {
    expect(loadedTables(newTreeState(), 'postgres', null)).toEqual({});
  });
});

describe('labels', () => {
  it('has a chip text and a label for every kind', () => {
    expect(kindBadge('table')).toEqual({ text: 'T', label: 'Table' });
    expect(kindBadge('matview').label).toBe('Materialized view');
    expect(kindBadge('folder').text).toBe('');
  });

  it('describes a column by type, key, and nullability', () => {
    expect(columnTitle(id)).toBe('integer, primary key, not null');
    expect(columnTitle(total)).toBe('numeric, nullable');
    expect(columnTitle(invoiceNo)).toBe('text');
  });
});
