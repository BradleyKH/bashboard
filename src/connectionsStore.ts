import {
  parseConnections,
  samePath,
  sqliteConnectionForPath,
  type Connection,
} from './connectionsModel';
import { platformOs, type Os } from './platform';
import {
  connectionsLoad,
  connectionsSave,
  dbClearPassword,
  onConnectionsChanged,
} from './databaseApi';

/** The core calls the store makes, injectable so tests need no Tauri. */
export interface ConnectionsBackend {
  load(): Promise<unknown>;
  save(connections: Connection[]): Promise<void>;
  onChanged(cb: (raw: unknown) => void): Promise<unknown>;
  clearPassword(connectionId: string): Promise<void>;
}

const TAURI_BACKEND: ConnectionsBackend = {
  load: connectionsLoad,
  save: (connections) => connectionsSave({ connections }),
  onChanged: onConnectionsChanged,
  clearPassword: dbClearPassword,
};

/** `conn` replaces the record with its id in place, or is appended when there is none. */
export function upsertConnection(list: readonly Connection[], conn: Connection): Connection[] {
  const i = list.findIndex((c) => c.id === conn.id);
  if (i < 0) return [...list, conn];
  const next = [...list];
  next[i] = conn;
  return next;
}

export function removeConnection(list: readonly Connection[], id: string): Connection[] {
  return list.filter((c) => c.id !== id);
}

/**
 * The saved connections (docs/design/database.md section 4.33), shared by every Database pane and
 * the connection dialog. It loads on first use, follows `connections://changed` so a hand edit of
 * connections.json shows up, and writes the whole file back on each change.
 */
export class ConnectionsStore {
  private connections: Connection[] = [];
  private loading: Promise<void> | null = null;
  private readonly subscribers = new Set<() => void>();
  /** Serializes `ensureSqlite` so two drops of one file save one connection. */
  private ensuring: Promise<unknown> = Promise.resolve();

  constructor(
    private readonly backend: ConnectionsBackend = TAURI_BACKEND,
    private readonly os: () => Os = platformOs,
  ) {}

  /** Idempotent; resolves once the first read is in. Never rejects outside Tauri. */
  load(): Promise<void> {
    this.loading ??= this.start();
    return this.loading;
  }

  /** Empty until the first load finishes; callers that need the file call `load()` first. */
  list(): readonly Connection[] {
    void this.load();
    return this.connections;
  }

  get(id: string): Connection | undefined {
    return this.list().find((c) => c.id === id);
  }

  async upsert(conn: Connection): Promise<void> {
    await this.load();
    await this.write(upsertConnection(this.connections, conn));
  }

  /** The saved SQLite connection for `path`, or a new one named after the file, saved first. */
  ensureSqlite(path: string): Promise<Connection> {
    const run = async (): Promise<Connection> => {
      await this.load();
      const os = this.os();
      const saved = this.connections.find(
        (c) => c.engine === 'sqlite' && c.path !== undefined && samePath(c.path, path, os),
      );
      if (saved) return saved;
      const conn = sqliteConnectionForPath(path);
      await this.write(upsertConnection(this.connections, conn));
      return conn;
    };
    const result = this.ensuring.then(run, run);
    this.ensuring = result.catch(() => {});
    return result;
  }

  /** Also forgets the connection's remembered and saved password. */
  async remove(id: string): Promise<void> {
    await this.load();
    await this.write(removeConnection(this.connections, id));
    await this.backend
      .clearPassword(id)
      .catch((e: unknown) => console.warn('clearing password failed:', e));
  }

  /** Does not call back immediately. Fires on every change, including a hand edit of the file. */
  onChange(cb: () => void): () => void {
    this.subscribers.add(cb);
    return () => this.subscribers.delete(cb);
  }

  private async start(): Promise<void> {
    try {
      await this.backend.onChanged((raw) => this.apply(raw));
    } catch (e) {
      console.warn('connection updates unavailable:', e);
    }
    try {
      this.apply(await this.backend.load());
    } catch (e) {
      // No core (browser-only run); the list stays empty.
      console.warn('connections unavailable:', e);
    }
  }

  private apply(raw: unknown): void {
    const { connections, warnings } = parseConnections(raw);
    for (const w of warnings) console.warn(`connections.json: ${w}`);
    this.connections = connections;
    this.notify();
  }

  /** Shows the change at once, and puts the old list back if the file could not be written. */
  private async write(next: Connection[]): Promise<void> {
    const previous = this.connections;
    this.connections = next;
    this.notify();
    try {
      await this.backend.save(next);
    } catch (e) {
      this.connections = previous;
      this.notify();
      throw e;
    }
  }

  private notify(): void {
    for (const cb of [...this.subscribers]) cb();
  }
}

export const connectionsStore = new ConnectionsStore();
