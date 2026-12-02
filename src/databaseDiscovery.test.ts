import { describe, expect, it } from 'vitest';
import type { Container, ContainerPort } from './containers';
import { draftForContainer, draftForListener, isSqliteFile } from './databaseDiscovery';
import type { Listener } from './ports';

function container(image: string, ports: ContainerPort[], name = 'db'): Container {
  return {
    engine: 'docker',
    id: 'abc123',
    name,
    image,
    state: 'running',
    statusText: 'Up 3 hours',
    ports,
    project: null,
    service: null,
    workingDir: null,
  } as Container;
}

function listener(name: string, port: number): Listener {
  return {
    port,
    addresses: ['127.0.0.1'],
    pid: 4242,
    startedAt: 1_700_000_000,
    name,
    command: '',
    cwd: null,
    ptyId: null,
    fromShell: false,
    system: false,
  } as Listener;
}

const tcp = (host: number, containerPort: number): ContainerPort => ({
  host,
  container: containerPort,
  protocol: 'tcp',
});

describe('isSqliteFile', () => {
  it('accepts the SQLite extensions in any case and either slash', () => {
    expect(isSqliteFile('C:\\data\\app.db')).toBe(true);
    expect(isSqliteFile('/home/me/cache.SQLITE')).toBe(true);
    expect(isSqliteFile('notes.sqlite3')).toBe(true);
    expect(isSqliteFile('old.db3')).toBe(true);
  });

  it('rejects other files, including names that only contain the extension', () => {
    expect(isSqliteFile('readme.md')).toBe(false);
    expect(isSqliteFile('backup.db.zip')).toBe(false);
    expect(isSqliteFile('db')).toBe(false);
  });
});

describe('draftForContainer', () => {
  it('drafts a postgres container with its user and database from the environment', () => {
    const draft = draftForContainer(container('postgres:16-alpine', [tcp(15432, 5432)], 'pg'), {
      POSTGRES_USER: 'app',
      POSTGRES_DB: 'shop',
    });
    expect(draft).toMatchObject({
      name: 'pg',
      engine: 'postgres',
      host: 'localhost',
      port: 15432,
      user: 'app',
      database: 'shop',
      auth: 'password',
      savePassword: false,
      readOnly: false,
      tag: 'none',
    });
    expect(draft?.id).toBeTruthy();
  });

  it('falls back to the postgres user and leaves the database unset when env has neither', () => {
    const draft = draftForContainer(container('postgres', [tcp(5432, 5432)]), {});
    expect(draft?.user).toBe('postgres');
    expect(draft?.database).toBeUndefined();
  });

  it('matches registry-prefixed and tagged images', () => {
    expect(draftForContainer(container('docker.io/library/postgres:15', [tcp(5432, 5432)]), {})?.engine).toBe('postgres');
    expect(draftForContainer(container('localhost:5000/postgres:16', [tcp(5432, 5432)]), {})?.engine).toBe('postgres');
    expect(draftForContainer(container('postgres@sha256:0123abcd', [tcp(5433, 5432)]), {})?.engine).toBe('postgres');
  });

  it('drafts a SQL Server container as sa, trusting its self-signed certificate', () => {
    const draft = draftForContainer(
      container('mcr.microsoft.com/mssql/server:2022-latest', [tcp(1433, 1433)], 'sql'),
      {},
    );
    expect(draft).toMatchObject({ engine: 'sqlserver', user: 'sa', port: 1433, tls: { mode: 'prefer', trustServerCertificate: true } });
    expect(draft?.database).toBeUndefined();
  });

  it('drafts a MySQL container with MYSQL_USER and MYSQL_DATABASE when set', () => {
    const draft = draftForContainer(container('mysql:8', [tcp(3307, 3306)]), { MYSQL_USER: 'web', MYSQL_DATABASE: 'shop' });
    expect(draft).toMatchObject({ engine: 'mysql', user: 'web', database: 'shop', port: 3307, auth: 'password', tls: { mode: 'prefer', trustServerCertificate: false } });
  });

  it('drafts a MySQL container as root with no database when the environment has neither', () => {
    const draft = draftForContainer(container('mysql:8', [tcp(3306, 3306)]), {});
    expect(draft).toMatchObject({ engine: 'mysql', user: 'root', port: 3306 });
    expect(draft?.database).toBeUndefined();
  });

  it('drafts a MariaDB container on the mysql engine, with a registry prefix and MARIADB names', () => {
    const draft = draftForContainer(
      container('docker.io/library/mariadb:11', [tcp(3306, 3306)]),
      { MARIADB_USER: 'app', MARIADB_DATABASE: 'inv', MYSQL_USER: 'ignored' },
    );
    expect(draft).toMatchObject({ engine: 'mysql', user: 'app', database: 'inv' });
    expect(draftForContainer(container('mariadb:11', [tcp(3306, 3306)]), {})).toMatchObject({ engine: 'mysql', user: 'root' });
    expect(draftForContainer(container('mysql/mysql-server:8', [tcp(3306, 3306)]), {})).toBeNull();
  });

  it('prefers the published port that maps the engine default over an earlier one', () => {
    const draft = draftForContainer(container('postgres:16', [tcp(9000, 9090), tcp(5433, 5432)]), {});
    expect(draft?.port).toBe(5433);
  });

  it('uses the first TCP port when none maps the default, and ignores UDP', () => {
    const draft = draftForContainer(
      container('postgres:16', [{ host: 53, container: 53, protocol: 'udp' }, tcp(8432, 6543)]),
      {},
    );
    expect(draft?.port).toBe(8432);
  });

  it('returns null for a container without published TCP ports', () => {
    expect(draftForContainer(container('postgres:16', []), {})).toBeNull();
    expect(draftForContainer(container('postgres:16', [{ host: 53, container: 53, protocol: 'udp' }]), {})).toBeNull();
  });

  it('returns null for an image that is not a database server', () => {
    expect(draftForContainer(container('nginx:latest', [tcp(8080, 80)]), {})).toBeNull();
    expect(draftForContainer(container('postgres-exporter', [tcp(9187, 9187)]), {})).toBeNull();
  });

  it('gives each draft a fresh id', () => {
    const c = container('postgres', [tcp(5432, 5432)]);
    expect(draftForContainer(c, {})?.id).not.toBe(draftForContainer(c, {})?.id);
  });
});

describe('draftForListener', () => {
  it('drafts a postgres listener on localhost at its port', () => {
    const draft = draftForListener(listener('postgres', 5432));
    expect(draft).toMatchObject({ engine: 'postgres', host: 'localhost', port: 5432, auth: 'password' });
    expect(draft?.user).toBeUndefined();
  });

  it('accepts sqlservr.exe with its extension and any case', () => {
    expect(draftForListener(listener('sqlservr.exe', 1433))).toMatchObject({ engine: 'sqlserver', port: 1433 });
    expect(draftForListener(listener('SQLSERVR', 1433))).toMatchObject({ engine: 'sqlserver' });
  });

  it('drafts mysqld and mariadbd listeners on the mysql engine', () => {
    expect(draftForListener(listener('mysqld.exe', 3306))).toMatchObject({ engine: 'mysql', port: 3306, auth: 'password' });
    expect(draftForListener(listener('mariadbd', 3307))).toMatchObject({ engine: 'mysql', port: 3307 });
    expect(draftForListener(listener('mysqld', 3306))?.user).toBeUndefined();
  });

  it('returns null for other programs', () => {
    expect(draftForListener(listener('node.exe', 3000))).toBeNull();
    expect(draftForListener(listener('postgres-helper', 5432))).toBeNull();
  });
});
