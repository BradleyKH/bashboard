import { describe, expect, it } from 'vitest';
import type { SchemaNode } from './databaseApi';
import {
  appendPlan,
  canExportAll,
  clipboardNeedsConfirm,
  confirmOptionsFor,
  databaseChoices,
  databaseNames,
  databaseSwitch,
  exportingText,
  fetchAllLimit,
  generatedStatement,
  insertTableName,
  passwordPromptError,
  schemaDatabaseArg,
  treeVisible,
  clampTreeWidth,
  DEFAULT_TREE_WIDTH,
  MIN_TREE_WIDTH,
} from './databasePaneModel';

function node(name: string, kind: SchemaNode['kind']): SchemaNode {
  return { name, kind, path: [name], expandable: true, detail: null, primaryKey: false, nullable: null };
}

describe('schemaDatabaseArg', () => {
  it('reads a server level from the database at the head of its path', () => {
    expect(schemaDatabaseArg('postgres', ['app', 'public', 'Tables', 't'])).toBe('app');
    expect(schemaDatabaseArg('sqlserver', ['master'])).toBe('master');
  });

  it("uses the connection's database for the root and for SQLite", () => {
    expect(schemaDatabaseArg('postgres', [])).toBeNull();
    expect(schemaDatabaseArg('sqlite', ['other', 'Tables', 'u'])).toBeNull();
  });
});

describe('database picker', () => {
  it('lists only database nodes', () => {
    expect(databaseNames([node('a', 'database'), node('Tables', 'folder'), node('b', 'database')])).toEqual(['a', 'b']);
  });

  it('keeps the current database when the server did not list it', () => {
    expect(databaseChoices(['a', 'b'], 'b')).toEqual(['a', 'b']);
    expect(databaseChoices(['a'], 'hidden')).toEqual(['hidden', 'a']);
    expect(databaseChoices(['a'], null)).toEqual(['a']);
  });

  it('reconnects Postgres, runs USE on SQL Server and MySQL, and has nothing for SQLite', () => {
    expect(databaseSwitch('postgres')).toBe('reconnect');
    expect(databaseSwitch('sqlserver')).toBe('use');
    expect(databaseSwitch('mysql')).toBe('use');
    expect(databaseSwitch('sqlite')).toBeNull();
  });
});

describe('fetchAllLimit', () => {
  it('asks for the rest up to maxRows, and none past it', () => {
    expect(fetchAllLimit(100000, 1000)).toBe(99000);
    expect(fetchAllLimit(1000, 1000)).toBe(0);
    expect(fetchAllLimit(500, 1000)).toBe(0);
  });
});

describe('insertTableName', () => {
  it('names the browsed table unquoted, schema first when there is one', () => {
    expect(insertTableName({ schema: 'public', table: 'orders' })).toBe('public.orders');
    expect(insertTableName({ schema: null, table: 'orders' })).toBe('orders');
    expect(insertTableName(null)).toBeNull();
  });
});

describe('confirmOptionsFor', () => {
  it('guards prod and passes read-only and the setting through', () => {
    expect(confirmOptionsFor({ tag: 'prod', readOnly: false }, false)).toEqual({ prod: true, sqlServerReadOnly: false, confirmWrites: false });
    expect(confirmOptionsFor({ tag: 'dev', readOnly: true }, true)).toEqual({ prod: false, sqlServerReadOnly: true, confirmWrites: true });
  });
});

describe('clipboardNeedsConfirm', () => {
  it('asks only for a clipboard export past 1,000 rows', () => {
    expect(clipboardNeedsConfirm(false, 1000)).toBe(false);
    expect(clipboardNeedsConfirm(false, 1001)).toBe(true);
    expect(clipboardNeedsConfirm(true, 50000)).toBe(false);
  });
});

describe('appendPlan', () => {
  it('replaces a blank editor', () => {
    expect(appendPlan('  \n', 'SELECT 1;')).toEqual({ from: 0, to: 3, insert: 'SELECT 1;', start: 0 });
  });

  it('adds a paragraph after existing text', () => {
    expect(appendPlan('SELECT 1;', 'SELECT 2;')).toEqual({ from: 9, to: 9, insert: '\n\nSELECT 2;', start: 11 });
    expect(appendPlan('SELECT 1;\n', 'SELECT 2;')).toEqual({ from: 10, to: 10, insert: '\nSELECT 2;', start: 11 });
    expect(appendPlan('SELECT 1;\n\n', 'SELECT 2;')).toEqual({ from: 11, to: 11, insert: 'SELECT 2;', start: 11 });
  });
});

describe('generatedStatement', () => {
  it('terminates a query once', () => {
    expect(generatedStatement('SELECT 1')).toBe('SELECT 1;');
    expect(generatedStatement('SELECT 1;')).toBe('SELECT 1;');
  });
});

describe('clampTreeWidth', () => {
  it('rounds a width, holds the minimum, and defaults anything not a finite number', () => {
    expect(clampTreeWidth(301.6)).toBe(302);
    expect(clampTreeWidth(10)).toBe(MIN_TREE_WIDTH);
    for (const bad of [undefined, null, '300', NaN, Infinity]) expect(clampTreeWidth(bad)).toBe(DEFAULT_TREE_WIDTH);
  });
});

describe('treeVisible', () => {
  it("follows the user's choice, and the button's peek while narrow", () => {
    expect(treeVisible(false, false, false)).toBe(true);
    expect(treeVisible(true, false, true)).toBe(false);
    expect(treeVisible(false, true, false)).toBe(false);
    expect(treeVisible(true, true, true)).toBe(true);
  });
});

describe('passwordPromptError', () => {
  it("shows the server's message for a refused password, and nothing when none was given", () => {
    expect(passwordPromptError('bashboard:needs-password')).toBeNull();
    expect(passwordPromptError('bashboard:auth-failed: password authentication failed for user "x"')).toBe(
      'password authentication failed for user "x"',
    );
    expect(passwordPromptError('bashboard:auth-failed')).toBe('The server refused the password.');
    expect(passwordPromptError('connection refused')).toBeNull();
  });
});

describe('canExportAll', () => {
  it('is offered while the cursor is open and every row read is kept', () => {
    expect(canExportAll(true, 1000, 100000)).toBe(true);
    expect(canExportAll(true, 100000, 100000)).toBe(true);
  });

  it('is withheld once rows past maxRows were streamed without being kept', () => {
    expect(canExportAll(true, 100001, 100000)).toBe(false);
  });

  it('is withheld when the cursor is closed', () => {
    expect(canExportAll(false, 10, 100000)).toBe(false);
  });
});

describe('exportingText', () => {
  it('shows the rows written with thousands separators', () => {
    expect(exportingText(120000)).toBe('Exporting 120,000 rows…');
    expect(exportingText(0)).toBe('Exporting 0 rows…');
    expect(exportingText(1)).toBe('Exporting 1 row…');
  });
});
