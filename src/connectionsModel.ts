// Saved database connections (docs/design/database.md section 3.36): the record shape of
// connections.json and a lenient parser for it. Pure, no DOM.

export type Engine = 'postgres' | 'sqlserver' | 'sqlite' | 'mysql';
export type Auth = 'password' | 'integrated' | 'tokenCommand' | 'none';
export type TlsMode = 'disable' | 'prefer' | 'require' | 'verify';
export type Tag = 'none' | 'dev' | 'test' | 'prod';

export interface Tls {
  mode: TlsMode;
  caFile?: string;
  trustServerCertificate: boolean;
}

export interface Connection {
  id: string;
  name: string;
  engine: Engine;
  host?: string;
  port?: number;
  database?: string;
  user?: string;
  /** SQLite only: the database file. */
  path?: string;
  auth: Auth;
  /** An argument list (no shell) whose first output line is the password; for `tokenCommand` auth. */
  tokenCommand?: string[];
  savePassword: boolean;
  tls: Tls;
  readOnly: boolean;
  tag: Tag;
  color?: string;
}

export interface ConnectionsFile {
  connections: Connection[];
}

const ENGINES: readonly Engine[] = ['postgres', 'sqlserver', 'sqlite', 'mysql'];
const AUTHS: readonly Auth[] = ['password', 'integrated', 'tokenCommand', 'none'];
const TLS_MODES: readonly TlsMode[] = ['disable', 'prefer', 'require', 'verify'];
const TAGS: readonly Tag[] = ['none', 'dev', 'test', 'prod'];

const DEFAULT_PORTS: Record<Engine, number | undefined> = {
  postgres: 5432,
  sqlserver: 1433,
  mysql: 3306,
  sqlite: undefined,
};

/** The engine's standard port; SQLite has none. */
export function defaultPort(engine: Engine): number | undefined {
  return DEFAULT_PORTS[engine];
}

export function newConnectionId(): string {
  return crypto.randomUUID();
}

/** A SQLite connection to `path`, named after the file. Not saved; the caller confirms it. */
export function sqliteConnectionForPath(path: string): Connection {
  const name = path.split(/[\\/]/).filter(Boolean).pop() ?? path;
  return {
    id: newConnectionId(),
    name,
    engine: 'sqlite',
    path,
    auth: 'none',
    savePassword: false,
    tls: { mode: 'disable', trustServerCertificate: false },
    readOnly: false,
    tag: 'none',
  };
}

function isLoopback(host: string | undefined): boolean {
  const h = (host ?? '').toLowerCase();
  return h === 'localhost' || h === '::1' || h === '[::1]' || h.startsWith('127.');
}

function str(v: unknown): string | undefined {
  return typeof v === 'string' && v.trim() !== '' ? v : undefined;
}

function oneOf<T extends string>(v: unknown, allowed: readonly T[]): T | undefined {
  return typeof v === 'string' && (allowed as readonly string[]).includes(v) ? (v as T) : undefined;
}

/**
 * Keeps each valid record and drops the rest with a warning, as the settings file does. A bad
 * optional field falls back to its default with a warning; a record missing what identifies it
 * (id, name, a known engine, and a host or file path) is dropped, since guessing one would point
 * a connection at the wrong server.
 */
export function parseConnections(raw: unknown): { connections: Connection[]; warnings: string[] } {
  const connections: Connection[] = [];
  const warnings: string[] = [];
  if (raw == null) return { connections, warnings };
  const list = (raw as { connections?: unknown }).connections;
  if (!Array.isArray(list)) {
    warnings.push('connections: expected a "connections" array');
    return { connections, warnings };
  }
  const seen = new Set<string>();
  list.forEach((entry, i) => {
    const label = `connections[${i}]`;
    if (typeof entry !== 'object' || entry === null || Array.isArray(entry)) {
      warnings.push(`${label}: not an object, ignored`);
      return;
    }
    const r = entry as Record<string, unknown>;
    const id = str(r.id);
    const name = str(r.name);
    const engine = oneOf(r.engine, ENGINES);
    if (!id) return void warnings.push(`${label}: missing id, ignored`);
    if (seen.has(id)) return void warnings.push(`${label}: duplicate id "${id}", ignored`);
    if (!name) return void warnings.push(`${label}: missing name, ignored`);
    if (!engine) return void warnings.push(`${label}: unknown engine, ignored`);
    const host = str(r.host);
    const path = str(r.path);
    if (engine === 'sqlite' ? !path : !host) {
      return void warnings.push(`${label}: missing ${engine === 'sqlite' ? 'path' : 'host'}, ignored`);
    }

    let port: number | undefined = DEFAULT_PORTS[engine];
    if (r.port != null) {
      if (typeof r.port === 'number' && Number.isInteger(r.port) && r.port >= 1 && r.port <= 65535) {
        port = r.port;
      } else {
        warnings.push(`${label}: invalid port, using the default`);
      }
    }
    if (engine === 'sqlite') port = undefined;

    const defaultAuth: Auth = engine === 'sqlite' ? 'none' : 'password';
    let auth = oneOf(r.auth, AUTHS) ?? defaultAuth;
    if (r.auth != null && !oneOf(r.auth, AUTHS)) {
      warnings.push(`${label}: unknown auth, using ${defaultAuth}`);
    }

    let tokenCommand: string[] | undefined;
    if (Array.isArray(r.tokenCommand) && r.tokenCommand.every((a) => typeof a === 'string')) {
      tokenCommand = r.tokenCommand.length ? (r.tokenCommand as string[]) : undefined;
    } else if (r.tokenCommand != null) {
      warnings.push(`${label}: tokenCommand must be a list of strings, ignored`);
    }
    if (auth === 'tokenCommand' && !tokenCommand) {
      warnings.push(`${label}: tokenCommand auth without a command, using password`);
      auth = 'password';
    }

    const t = (typeof r.tls === 'object' && r.tls !== null ? r.tls : {}) as Record<string, unknown>;
    const mode = oneOf(t.mode, TLS_MODES) ?? (isLoopback(host) ? 'prefer' : 'verify');
    const tls: Tls = { mode, trustServerCertificate: t.trustServerCertificate === true };
    const caFile = str(t.caFile);
    if (caFile) tls.caFile = caFile;

    const tag = oneOf(r.tag, TAGS) ?? 'none';
    if (r.tag != null && !oneOf(r.tag, TAGS)) warnings.push(`${label}: unknown tag, using none`);

    const conn: Connection = {
      id,
      name,
      engine,
      auth,
      savePassword: r.savePassword === true,
      tls,
      readOnly: r.readOnly === true,
      tag,
    };
    if (host) conn.host = host;
    if (port !== undefined) conn.port = port;
    const database = str(r.database);
    if (database) conn.database = database;
    const user = str(r.user);
    if (user) conn.user = user;
    if (engine === 'sqlite' && path) conn.path = path;
    if (tokenCommand) conn.tokenCommand = tokenCommand;
    const color = str(r.color);
    if (color) conn.color = color;
    seen.add(id);
    connections.push(conn);
  });
  return { connections, warnings };
}
