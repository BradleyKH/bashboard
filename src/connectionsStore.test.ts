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
