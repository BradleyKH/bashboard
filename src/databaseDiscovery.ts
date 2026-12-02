// Turns a container or a listening port that looks like a database server into an unsaved
// connection draft (docs/design/database.md section 4.33, "Discovery"). Pure, no DOM.
import { defaultPort, newConnectionId, type Connection, type Engine } from './connectionsModel';
import type { Container, ContainerPort } from './containers';
import type { Listener } from './ports';
import { processLabel } from './portsModel';

const SQLITE_EXTENSION = /\.(db|sqlite|sqlite3|db3)$/i;

/** Whether a path names a file the SQLite engine can open, judged by its extension. */
export function isSqliteFile(path: string): boolean {
  return SQLITE_EXTENSION.test(path);
}

type ImageKind = 'postgres' | 'mssql' | 'mysql' | 'mariadb';

const KIND_ENGINE: Record<ImageKind, Engine> = {
  postgres: 'postgres',
  mssql: 'sqlserver',
  mysql: 'mysql',
  mariadb: 'mysql',
};

const IMAGE_KINDS: Record<string, ImageKind> = {
  postgres: 'postgres',
  'mssql/server': 'mssql',
  mysql: 'mysql',
  mariadb: 'mariadb',
};

/** The repository path without digest, tag, registry host, or Docker Hub's `library/` prefix. */
function repositoryOf(image: string): string {
  let s = image.trim().toLowerCase().split('@')[0];
  // A colon after the last slash is a tag; one before it is a registry port.
  const colon = s.indexOf(':', s.lastIndexOf('/') + 1);
  if (colon !== -1) s = s.slice(0, colon);
  const parts = s.split('/');
  if (parts.length > 1 && /[.:]|^localhost$/.test(parts[0])) parts.shift();
  if (parts.length === 2 && parts[0] === 'library') parts.shift();
  return parts.join('/');
}

function imageKind(image: string): ImageKind | undefined {
  return IMAGE_KINDS[repositoryOf(image)];
}

/** The first published TCP port that maps the engine's default, else the first TCP port. */
function hostPort(ports: readonly ContainerPort[], engine: Engine): number | undefined {
  const tcp = ports.filter((p) => p.protocol.toLowerCase() === 'tcp');
  const fallback = defaultPort(engine);
  return (tcp.find((p) => p.container === fallback) ?? tcp[0])?.host;
}

function envValue(env: Record<string, string>, key: string): string | undefined {
  const v = env[key];
  return v !== undefined && v.trim() !== '' ? v : undefined;
}

function draft(name: string, engine: Engine, port: number, user: string | undefined, database: string | undefined, trustServerCertificate: boolean): Connection {
  const conn: Connection = {
    id: newConnectionId(),
    name,
    engine,
    host: 'localhost',
    port,
    auth: 'password',
    savePassword: false,
    // Matches the loopback default in parseConnections.
    tls: { mode: 'prefer', trustServerCertificate },
    readOnly: false,
    tag: 'none',
  };
  if (user) conn.user = user;
  if (database) conn.database = database;
  return conn;
}

/**
 * A draft for a database container, or null when the image is not a known engine or no TCP port
 * is published (nothing to connect to). `env` is the container's environment from inspect.
 */
export function draftForContainer(container: Container, env: Record<string, string>): Connection | null {
  const kind = imageKind(container.image);
  if (!kind) return null;
  const engine = KIND_ENGINE[kind];
  const port = hostPort(container.ports, engine);
  if (port === undefined) return null;

  const name = container.name.trim() || container.image;
  switch (kind) {
    case 'postgres':
      return draft(name, engine, port, envValue(env, 'POSTGRES_USER') ?? 'postgres', envValue(env, 'POSTGRES_DB'), false);
    case 'mssql':
      // The image generates a self-signed certificate, so a fresh container would fail verification.
      return draft(name, engine, port, 'sa', undefined, true);
    case 'mysql':
      return draft(name, engine, port, envValue(env, 'MYSQL_USER') ?? 'root', envValue(env, 'MYSQL_DATABASE'), false);
    case 'mariadb':
      return draft(name, engine, port, envValue(env, 'MARIADB_USER') ?? 'root', envValue(env, 'MARIADB_DATABASE'), false);
  }
}

const PROGRAM_ENGINES: Record<string, Engine> = {
  postgres: 'postgres',
  sqlservr: 'sqlserver',
  mysqld: 'mysql',
  mariadbd: 'mysql',
};

/** A draft for a listening database server on localhost, or null for any other program. */
export function draftForListener(listener: Listener): Connection | null {
  const engine = PROGRAM_ENGINES[processLabel(listener.name).toLowerCase()];
  if (!engine) return null;
  const label = processLabel(listener.name);
  return draft(`${label} (port ${listener.port})`, engine, listener.port, undefined, undefined, false);
}
