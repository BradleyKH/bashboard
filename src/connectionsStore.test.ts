import { describe, expect, it, vi } from 'vitest';
import { sqliteConnectionForPath, type Connection } from './connectionsModel';
import {
  ConnectionsStore,
  removeConnection,
  upsertConnection,
  type ConnectionsBackend,
} from './connectionsStore';

const a = { ...sqliteConnectionForPath('C:/data/a.db'), id: 'a' };
const b = { ...sqliteConnectionForPath('C:/data/b.db'), id: 'b' };

describe('upsertConnection and removeConnection', () => {
  it('appends a new id and replaces an existing one in place', () => {
    expect(upsertConnection([a], b).map((c) => c.id)).toEqual(['a', 'b']);
    const renamed = { ...a, name: 'renamed' };
    expect(upsertConnection([a, b], renamed)).toEqual([renamed, b]);
  });

  it('does not mutate its input', () => {
    const list = [a];
    upsertConnection(list, b);
    removeConnection(list, 'a');
    expect(list).toEqual([a]);
  });

  it('removes by id and ignores an unknown one', () => {
    expect(removeConnection([a, b], 'a')).toEqual([b]);
    expect(removeConnection([a], 'zzz')).toEqual([a]);
  });
});

function backend(file: unknown, overrides: Partial<ConnectionsBackend> = {}) {
  let changed: (raw: unknown) => void = () => {};
  const be: ConnectionsBackend = {
    load: vi.fn(async () => file),
    save: vi.fn(async () => {}),
    onChanged: vi.fn(async (cb) => {
      changed = cb;
    }),
    clearPassword: vi.fn(async () => {}),
    ...overrides,
  };
  return { be, fire: (raw: unknown) => changed(raw) };
}

describe('ConnectionsStore', () => {
  it('loads once, on first use, and parses leniently', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const { be } = backend({ connections: [a, { id: 'bad' }] });
    const store = new ConnectionsStore(be);
    expect(store.list()).toEqual([]);
    await store.load();
    await store.load();
    expect(be.load).toHaveBeenCalledTimes(1);
    expect(store.list()).toEqual([a]);
    expect(store.get('a')).toEqual(a);
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
  });

  it('writes the whole file on upsert and notifies', async () => {
    const { be } = backend({ connections: [a] });
    const store = new ConnectionsStore(be);
    const cb = vi.fn();
    store.onChange(cb);
    await store.upsert(b);
    expect(be.save).toHaveBeenCalledWith([a, b]);
    expect(cb).toHaveBeenCalled();
  });

  it('puts the list back when a save fails', async () => {
    const { be } = backend(
      { connections: [a] },
      { save: vi.fn(async () => Promise.reject(new Error('disk full'))) },
    );
    const store = new ConnectionsStore(be);
    await expect(store.upsert(b)).rejects.toThrow('disk full');
    expect(store.list()).toEqual([a]);
  });

  it('clears the password on remove', async () => {
    const { be } = backend({ connections: [a, b] });
    const store = new ConnectionsStore(be);
    await store.remove('a');
    expect(be.save).toHaveBeenCalledWith([b]);
    expect(be.clearPassword).toHaveBeenCalledWith('a');
  });

  it('follows connections://changed and stops calling an unsubscribed callback', async () => {
    const { be, fire } = backend({ connections: [a] });
    const store = new ConnectionsStore(be);
    await store.load();
    const cb = vi.fn();
    const off = store.onChange(cb);
    fire({ connections: [a, b] });
    expect(store.list().map((c: Connection) => c.id)).toEqual(['a', 'b']);
    expect(cb).toHaveBeenCalledTimes(1);
    off();
    fire({ connections: [] });
    expect(cb).toHaveBeenCalledTimes(1);
  });

  it('stays empty when the core is unavailable', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const { be } = backend(null, { load: vi.fn(async () => Promise.reject(new Error('no core'))) });
    const store = new ConnectionsStore(be);
    await store.load();
    expect(store.list()).toEqual([]);
    warn.mockRestore();
  });
});

describe('ensureSqlite', () => {
  it('returns the saved connection for a path without saving again', async () => {
    const { be } = backend({ connections: [a] });
    const store = new ConnectionsStore(be, () => 'linux');
    expect(await store.ensureSqlite('C:/data/a.db')).toEqual(a);
    expect(be.save).not.toHaveBeenCalled();
  });

  it('saves a new connection named after the file', async () => {
    const { be } = backend({ connections: [a] });
    const store = new ConnectionsStore(be, () => 'linux');
    const conn = await store.ensureSqlite('/home/me/notes.sqlite3');
    expect(conn).toMatchObject({ engine: 'sqlite', name: 'notes.sqlite3', path: '/home/me/notes.sqlite3' });
    expect(be.save).toHaveBeenCalledWith([a, conn]);
    expect(store.get(conn.id)).toEqual(conn);
  });

  it('matches paths case-insensitively on Windows only', async () => {
    const win = backend({ connections: [a] });
    const store = new ConnectionsStore(win.be, () => 'windows');
    expect(await store.ensureSqlite('c:\\DATA\\A.db')).toEqual(a);
    expect(win.be.save).not.toHaveBeenCalled();

    const lin = backend({ connections: [a] });
    const other = new ConnectionsStore(lin.be, () => 'linux');
    const conn = await other.ensureSqlite('c:/DATA/A.db');
    expect(conn.id).not.toBe(a.id);
  });

  it('ignores a server connection that happens to share a path field', async () => {
    const pgConn: Connection = { ...a, id: 'p', engine: 'postgres', host: 'h' };
    const { be } = backend({ connections: [pgConn] });
    const store = new ConnectionsStore(be, () => 'linux');
    const conn = await store.ensureSqlite('C:/data/a.db');
    expect(conn.id).not.toBe('p');
  });

  it('saves one connection when the same file is ensured twice at once', async () => {
    const { be } = backend({ connections: [] });
    const store = new ConnectionsStore(be, () => 'linux');
    const [x, y] = await Promise.all([store.ensureSqlite('/d/x.db'), store.ensureSqlite('/d/x.db')]);
    expect(x.id).toBe(y.id);
    expect(be.save).toHaveBeenCalledTimes(1);
  });

  it('rejects when the save fails and still serves the next call', async () => {
    const save = vi.fn().mockRejectedValueOnce(new Error('disk full')).mockResolvedValue(undefined);
    const { be } = backend({ connections: [] }, { save });
    const store = new ConnectionsStore(be, () => 'linux');
    await expect(store.ensureSqlite('/d/x.db')).rejects.toThrow('disk full');
    expect(store.list()).toEqual([]);
    await expect(store.ensureSqlite('/d/x.db')).resolves.toMatchObject({ path: '/d/x.db' });
  });
});
