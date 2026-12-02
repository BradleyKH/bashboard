import { describe, expect, it } from 'vitest';
import {
  authOptions,
  defaultPort,
  defaultTlsMode,
  needsPasswordPrompt,
  newServerConnection,
  samePath,
  splitSqlServerHost,
  validateConnection,
  type Connection,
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

describe('agentAccess', () => {
  const entry = { id: 'a', name: 'A', engine: 'sqlite', path: '/a.db' };

  it('is absent unless the record says true', () => {
    const parsed = parseConnections({ connections: [entry, { ...entry, id: 'b', agentAccess: false }] });
    expect(parsed.warnings).toEqual([]);
    expect(parsed.connections.map((c) => 'agentAccess' in c)).toEqual([false, false]);
  });

  it('is kept when true and survives a serialize and parse round trip', () => {
    const first = parseConnections({ connections: [{ ...entry, agentAccess: true }] });
    expect(first.connections[0].agentAccess).toBe(true);
    const again = parseConnections(JSON.parse(JSON.stringify({ connections: first.connections })));
    expect(again.warnings).toEqual([]);
    expect(again.connections).toEqual(first.connections);
  });

  it('warns and drops a value that is not a boolean', () => {
    const { connections, warnings } = parseConnections({ connections: [{ ...entry, agentAccess: 'yes' }] });
    expect(connections).toHaveLength(1);
    expect('agentAccess' in connections[0]).toBe(false);
    expect(warnings).toHaveLength(1);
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

function pg(over: Partial<Connection> = {}): Connection {
  return { ...newServerConnection('postgres'), name: 'pg', host: 'db.example.com', user: 'app', ...over };
}

describe('needsPasswordPrompt', () => {
  it('asks only for password auth that is not saved', () => {
    expect(needsPasswordPrompt(pg({ auth: 'password', savePassword: false }))).toBe(true);
    expect(needsPasswordPrompt(pg({ auth: 'password', savePassword: true }))).toBe(false);
    expect(needsPasswordPrompt(pg({ auth: 'tokenCommand' }))).toBe(false);
    expect(needsPasswordPrompt(pg({ auth: 'none' }))).toBe(false);
    expect(needsPasswordPrompt(sqliteConnectionForPath('/x.db'))).toBe(false);
  });
});

describe('authOptions', () => {
  it('offers Windows authentication only to SQL Server on Windows', () => {
    expect(authOptions('sqlserver', 'windows')).toEqual(['password', 'integrated', 'tokenCommand']);
    expect(authOptions('sqlserver', 'linux')).toEqual(['password', 'tokenCommand']);
    expect(authOptions('sqlserver', 'macos')).not.toContain('integrated');
    expect(authOptions('postgres', 'windows')).not.toContain('integrated');
  });

  it('offers MySQL a password, a token command, or no credential', () => {
    expect(authOptions('mysql', 'windows')).toEqual(['password', 'tokenCommand', 'none']);
  });

  it('gives SQLite no login', () => {
    expect(authOptions('sqlite', 'windows')).toEqual(['none']);
  });
});

describe('defaultTlsMode and newServerConnection', () => {
  it('prefers TLS on loopback and verifies elsewhere', () => {
    expect(defaultTlsMode('localhost')).toBe('prefer');
    expect(defaultTlsMode('127.0.0.1')).toBe('prefer');
    expect(defaultTlsMode('db.example.com')).toBe('verify');
    expect(defaultTlsMode(undefined)).toBe('verify');
  });

  it('starts a blank server connection with the engine port and a fresh id', () => {
    const a = newServerConnection('sqlserver');
    expect(a).toMatchObject({ engine: 'sqlserver', port: 1433, auth: 'password', name: '' });
    expect(newServerConnection('sqlserver').id).not.toBe(a.id);
  });
});

describe('splitSqlServerHost', () => {
  it('splits a named instance', () => {
    expect(splitSqlServerHost('.\\SQLEXPRESS')).toEqual({ host: '.', instance: 'SQLEXPRESS' });
    expect(splitSqlServerHost('db01')).toEqual({ host: 'db01' });
  });
});

describe('validateConnection', () => {
  it('accepts a complete server connection', () => {
    expect(validateConnection(pg(), 'windows')).toEqual({});
  });

  it('requires a name and a host', () => {
    expect(validateConnection(pg({ name: ' ', host: '' }), 'windows')).toMatchObject({
      name: expect.any(String),
      host: expect.any(String),
    });
  });

  it('rejects a host with whitespace', () => {
    expect(validateConnection(pg({ host: 'my host' }), 'windows').host).toBeDefined();
  });

  it('allows host\\instance only for SQL Server', () => {
    const ss = { ...newServerConnection('sqlserver'), name: 's', host: '.\\SQLEXPRESS', user: 'sa' };
    expect(validateConnection(ss, 'windows')).toEqual({});
    expect(validateConnection(pg({ host: 'db\\inst' }), 'windows').host).toBeDefined();
    expect(validateConnection({ ...ss, host: 'db\\' }, 'windows').host).toBeDefined();
    expect(validateConnection({ ...ss, host: '\\inst' }, 'windows').host).toBeDefined();
    expect(validateConnection({ ...ss, host: 'a\\b\\c' }, 'windows').host).toBeDefined();
  });

  it('range-checks a present port and lets an absent one default', () => {
    expect(validateConnection(pg({ port: undefined }), 'windows').port).toBeUndefined();
    expect(validateConnection(pg({ port: 1 }), 'windows').port).toBeUndefined();
    expect(validateConnection(pg({ port: 65535 }), 'windows').port).toBeUndefined();
    for (const port of [0, 65536, -1, 5432.5, NaN]) {
      expect(validateConnection(pg({ port }), 'windows').port).toBeDefined();
    }
  });

  it('requires a user for password auth but not for Windows sign-in or an Entra SQL Server token', () => {
    expect(validateConnection(pg({ user: '' }), 'windows').user).toBeDefined();
    const ss = { ...newServerConnection('sqlserver'), name: 's', host: 'db' };
    expect(validateConnection({ ...ss, auth: 'integrated' }, 'windows')).toEqual({});
    expect(
      validateConnection({ ...ss, auth: 'tokenCommand', tokenCommand: ['az'] }, 'windows'),
    ).toEqual({});
    expect(
      validateConnection(pg({ auth: 'tokenCommand', tokenCommand: ['aws'], user: '' }), 'windows').user,
    ).toBeDefined();
  });

  it('rejects Windows authentication off Windows and on other engines', () => {
    const ss = { ...newServerConnection('sqlserver'), name: 's', host: 'db', auth: 'integrated' as const };
    expect(validateConnection(ss, 'linux').auth).toBeDefined();
    expect(validateConnection(pg({ auth: 'integrated' }), 'windows').auth).toBeDefined();
  });

  it('accepts MySQL password, token command, and none, and refuses Windows authentication', () => {
    const my = (over: Partial<Connection> = {}): Connection =>
      ({ ...newServerConnection('mysql'), name: 'my', host: 'db', user: 'root', ...over });
    expect(my().port).toBe(3306);
    expect(validateConnection(my(), 'windows')).toEqual({});
    expect(validateConnection(my({ auth: 'none' }), 'windows')).toEqual({});
    expect(validateConnection(my({ auth: 'tokenCommand', tokenCommand: ['aws'] }), 'windows')).toEqual({});
    expect(validateConnection(my({ auth: 'tokenCommand', tokenCommand: ['aws'], user: '' }), 'windows').user).toBeDefined();
    expect(validateConnection(my({ auth: 'integrated' }), 'windows').auth).toBeDefined();
  });

  it('requires a command, with a program first, for token auth', () => {
    expect(validateConnection(pg({ auth: 'tokenCommand' }), 'windows').tokenCommand).toBeDefined();
    expect(
      validateConnection(pg({ auth: 'tokenCommand', tokenCommand: [] }), 'windows').tokenCommand,
    ).toBeDefined();
    expect(
      validateConnection(pg({ auth: 'tokenCommand', tokenCommand: [' ', 'x'] }), 'windows').tokenCommand,
    ).toBeDefined();
    expect(
      validateConnection(pg({ auth: 'tokenCommand', tokenCommand: ['op', 'read', 'x'] }), 'windows')
        .tokenCommand,
    ).toBeUndefined();
  });

  it('checks a SQLite connection for a name and a file only', () => {
    expect(validateConnection(sqliteConnectionForPath('/tmp/x.db'), 'linux')).toEqual({});
    expect(validateConnection({ ...sqliteConnectionForPath(''), name: 'n' }, 'linux')).toEqual({
      path: expect.any(String),
    });
  });
});

describe('samePath', () => {
  it('ignores case and slash direction on Windows', () => {
    expect(samePath('C:\\Data\\App.db', 'c:/data/app.db', 'windows')).toBe(true);
    expect(samePath('C:\\Data\\a.db', 'C:\\Data\\b.db', 'windows')).toBe(false);
  });

  it('is exact elsewhere', () => {
    expect(samePath('/Data/app.db', '/data/app.db', 'linux')).toBe(false);
    expect(samePath('/data/app.db', '/data/app.db', 'macos')).toBe(true);
  });
});
