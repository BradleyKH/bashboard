// Saved database connections (docs/design/database.md section 3.36): the record shape of
// connections.json, a lenient parser for it, and the checks the connection dialog and the pane
// share (what auth an engine offers, what a connection still lacks). Pure, no DOM.
import { platformOs, type Os } from './platform';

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
  /** Lets `bb db query` run SQL on this connection; absent means no. */
  agentAccess?: boolean;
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

/** The TLS mode a connection to `host` starts with: loopback skips verification, everything else checks. */
export function defaultTlsMode(host: string | undefined): TlsMode {
  return isLoopback(host) ? 'prefer' : 'verify';
}

/** A blank connection to a network engine, for the dialog's "new" form; the user fills host and name. */
export function newServerConnection(engine: Exclude<Engine, 'sqlite'>): Connection {
  return {
    id: newConnectionId(),
    name: '',
    engine,
    port: defaultPort(engine),
    auth: 'password',
    savePassword: false,
    tls: { mode: defaultTlsMode(undefined), trustServerCertificate: false },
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
    const mode = oneOf(t.mode, TLS_MODES) ?? defaultTlsMode(host);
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
    if (r.agentAccess === true) conn.agentAccess = true;
    else if (r.agentAccess != null && r.agentAccess !== false) {
      warnings.push(`${label}: agentAccess must be true or false, ignored`);
    }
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

/**
 * The auth methods the dialog offers for an engine on `os`. Windows authentication is SQL Server
 * on Windows only; SQLite has no login.
 */
export function authOptions(engine: Engine, os: Os = platformOs()): Auth[] {
  switch (engine) {
    case 'sqlite':
      return ['none'];
    case 'sqlserver':
      return os === 'windows' ? ['password', 'integrated', 'tokenCommand'] : ['password', 'tokenCommand'];
    default:
      return ['password', 'tokenCommand', 'none'];
  }
}

/** Whether connecting must ask for a password first: one is needed and the credential store has none. */
export function needsPasswordPrompt(conn: Connection): boolean {
  return conn.auth === 'password' && !conn.savePassword;
}

/** The part of a SQL Server `host\instance` before and after the backslash. */
export function splitSqlServerHost(host: string): { host: string; instance?: string } {
  const i = host.indexOf('\\');
  return i < 0 ? { host } : { host: host.slice(0, i), instance: host.slice(i + 1) };
}

/** The connection fields a validation error can point at. */
export type ConnectionField = 'name' | 'host' | 'port' | 'path' | 'user' | 'auth' | 'tokenCommand';
export type ConnectionErrors = Partial<Record<ConnectionField, string>>;

/**
 * What stops a connection from being saved, by field; empty when it is fine. A port that is
 * absent means the engine's default, so only a present one is range-checked.
 */
export function validateConnection(conn: Connection, os: Os = platformOs()): ConnectionErrors {
  const errors: ConnectionErrors = {};
  if (!conn.name.trim()) errors.name = 'Enter a name.';

  if (conn.engine === 'sqlite') {
    if (!conn.path?.trim()) errors.path = 'Choose a database file.';
    return errors;
  }

  const host = (conn.host ?? '').trim();
  if (!host) {
    errors.host = 'Enter a host.';
  } else if (/\s/.test(host)) {
    errors.host = 'A host has no spaces.';
  } else if (conn.engine === 'sqlserver') {
    const parts = host.split('\\');
    if (parts.length > 2 || !parts[0] || (parts.length === 2 && !parts[1])) {
      errors.host = 'Use host or host\\instance.';
    }
  } else if (host.includes('\\')) {
    errors.host = 'Only SQL Server takes a host\\instance.';
  }

  if (conn.port !== undefined) {
    if (!Number.isInteger(conn.port) || conn.port < 1 || conn.port > 65535) {
      errors.port = 'The port is a number from 1 to 65535.';
    }
  }

  if (!authOptions(conn.engine, os).includes(conn.auth)) {
    errors.auth =
      conn.auth === 'integrated'
        ? 'Windows authentication needs SQL Server on Windows.'
        : 'This engine does not offer that sign-in method.';
  }

  if (conn.auth === 'tokenCommand' && !conn.tokenCommand?.[0]?.trim()) {
    errors.tokenCommand = 'Enter the command that prints the token.';
  }

  // Entra tokens for SQL Server identify the user themselves; Windows sign-in has no login name.
  const needsUser =
    conn.auth === 'password' ||
    conn.auth === 'none' ||
    (conn.auth === 'tokenCommand' && conn.engine !== 'sqlserver');
  if (needsUser && !conn.user?.trim()) errors.user = 'Enter a user.';

  return errors;
}

/**
 * Whether two file paths name the same file for the purpose of finding a saved SQLite
 * connection. Windows paths ignore case and treat `/` as `\`; elsewhere paths are exact.
 */
export function samePath(a: string, b: string, os: Os = platformOs()): boolean {
  if (os !== 'windows') return a === b;
  const norm = (p: string) => p.replace(/\//g,'\\').replace(/\\+$/, '').toLowerCase();
  return norm(a) === norm(b);
}
