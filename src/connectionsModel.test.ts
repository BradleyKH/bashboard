import { describe, expect, it } from 'vitest';
import {
  defaultPort,
  newConnectionId,
  parseConnections,
  sqliteConnectionForPath,
} from './connectionsModel';

describe('parseConnections', () => {
  it('returns nothing for a missing file', () => {
    expect(parseConnections(null)).toEqual({ connections: [], warnings: [] });
    expect(parseConnections(undefined).connections).toEqual([]);
  });

  it('warns when the connections key is not a list', () => {
    const { connections, warnings } = parseConnections({ connections: 5 });
    expect(connections).toEqual([]);
    expect(warnings).toHaveLength(1);
  });

  it('fills defaults by engine', () => {
    const { connections, warnings } = parseConnections({
      connections: [
        { id: 'a', name: 'Local PG', engine: 'postgres', host: 'localhost' },
        { id: 'b', name: 'Prod SQL', engine: 'sqlserver', host: 'db.example.com' },
        { id: 'c', name: 'Lite', engine: 'sqlite', path: 'C:\\data\\app.db' },
      ],
    });
    expect(warnings).toEqual([]);
    expect(connections[0]).toMatchObject({
      port: 5432,
      auth: 'password',
      tag: 'none',
      readOnly: false,
      savePassword: false,
      tls: { mode: 'prefer', trustServerCertificate: false },
    });
    expect(connections[1]).toMatchObject({ port: 1433, tls: { mode: 'verify' } });
    expect(connections[2]).toMatchObject({ auth: 'none', path: 'C:\\data\\app.db' });
    expect(connections[2].port).toBeUndefined();
  });

  it('keeps valid records and drops invalid ones with a warning each', () => {
    const { connections, warnings } = parseConnections({
      connections: [
        { id: 'ok', name: 'Fine', engine: 'postgres', host: 'h' },
        { name: 'No id', engine: 'postgres', host: 'h' },
        { id: 'x', name: 'Bad engine', engine: 'oracle', host: 'h' },
        { id: 'y', name: 'No host', engine: 'postgres' },
        { id: 'z', name: 'No path', engine: 'sqlite' },
        { id: 'ok', name: 'Duplicate', engine: 'postgres', host: 'h' },
        'nonsense',
      ],
    });
    expect(connections.map((c) => c.id)).toEqual(['ok']);
    expect(warnings).toHaveLength(6);
  });

  it('falls back per field instead of dropping the record', () => {
    const { connections, warnings } = parseConnections({
      connections: [
        {
          id: 'a',
          name: 'A',
          engine: 'postgres',
          host: 'h',
          port: 99999,
          auth: 'kerberos',
          tag: 'staging',
          tokenCommand: 'az login',
        },
      ],
    });
    expect(connections).toHaveLength(1);
    expect(connections[0]).toMatchObject({ port: 5432, auth: 'password', tag: 'none' });
    expect(connections[0].tokenCommand).toBeUndefined();
    expect(warnings).toHaveLength(4);
  });

  it('keeps a token command list and falls back when tokenCommand auth has none', () => {
    const ok = parseConnections({
      connections: [
        {
          id: 'a',
          name: 'A',
          engine: 'postgres',
          host: 'h',
          auth: 'tokenCommand',
          tokenCommand: ['az', 'account', 'get-access-token'],
        },
      ],
    });
    expect(ok.connections[0].auth).toBe('tokenCommand');
    expect(ok.connections[0].tokenCommand).toEqual(['az', 'account', 'get-access-token']);
    const bad = parseConnections({
      connections: [{ id: 'a', name: 'A', engine: 'postgres', host: 'h', auth: 'tokenCommand' }],
    });
    expect(bad.connections[0].auth).toBe('password');
    expect(bad.warnings).toHaveLength(1);
  });

  it('reads tls, tag, readOnly, and color, and treats null fields as absent', () => {
    const { connections, warnings } = parseConnections({
      connections: [
        {
          id: 'a',
          name: 'A',
          engine: 'sqlserver',
          host: 'h',
          port: 1444,
          database: null,
          user: 'sa',
          tls: { mode: 'require', caFile: '/ca.pem', trustServerCertificate: true },
          tag: 'prod',
          readOnly: true,
          savePassword: true,
          color: '#ff0000',
        },
      ],
    });
    expect(warnings).toEqual([]);
    expect(connections[0]).toEqual({
      id: 'a',
      name: 'A',
      engine: 'sqlserver',
      host: 'h',
      port: 1444,
      user: 'sa',
      auth: 'password',
      savePassword: true,
      tls: { mode: 'require', caFile: '/ca.pem', trustServerCertificate: true },
      readOnly: true,
      tag: 'prod',
      color: '#ff0000',
    });
  });
});

describe('defaultPort', () => {
  it('gives each network engine its standard port', () => {
    expect(defaultPort('postgres')).toBe(5432);
    expect(defaultPort('sqlserver')).toBe(1433);
    expect(defaultPort('mysql')).toBe(3306);
    expect(defaultPort('sqlite')).toBeUndefined();
  });
});

describe('sqliteConnectionForPath', () => {
  it('names the connection after the file, for either separator', () => {
    expect(sqliteConnectionForPath('C:\\data\\app.db')).toMatchObject({
      name: 'app.db',
      path: 'C:\\data\\app.db',
      engine: 'sqlite',
    });
    expect(sqliteConnectionForPath('/home/me/notes.sqlite3').name).toBe('notes.sqlite3');
  });

  it('survives parsing unchanged', () => {
    const conn = sqliteConnectionForPath('/tmp/x.db');
    expect(parseConnections({ connections: [conn] })).toEqual({ connections: [conn], warnings: [] });
  });
});

describe('newConnectionId', () => {
  it('is unique per call', () => {
    expect(newConnectionId()).not.toBe(newConnectionId());
  });
});
