import { describe, expect, it, vi } from 'vitest';
import type { MenuEntry, MenuItem } from './contextMenuModel';
import { portMenuItems } from './portMenus';
import type { Listener } from './ports';

function listener(over: Partial<Listener> = {}): Listener {
  return {
    port: 3000,
    addresses: ['127.0.0.1'],
    pid: 10,
    startedAt: 0,
    name: 'node.exe',
    command: '',
    cwd: null,
    ptyId: null,
    fromShell: false,
    system: false,
    own: false,
    ...over,
  };
}

const labels = (entries: MenuEntry[]): string[] =>
  entries.filter((e): e is MenuItem => e.kind === 'item').map((e) => e.label);

const handlers = () => ({ onOpenUrl: vi.fn(), onCopy: vi.fn(), onStop: vi.fn(), onOpenDatabase: vi.fn() });

describe('portMenuItems Open in Database', () => {
  it('is offered for a database server and hands over a draft on its port', () => {
    const h = handlers();
    const entries = portMenuItems(listener({ name: 'postgres.exe', port: 5433 }), h);
    expect(labels(entries)).toContain('Open in Database');
    (entries.find((e) => e.kind === 'item' && e.label === 'Open in Database') as MenuItem).run();
    expect(h.onOpenDatabase).toHaveBeenCalledWith(expect.objectContaining({ engine: 'postgres', host: 'localhost', port: 5433 }));
  });

  it('is left out for other programs and when the handler is absent', () => {
    expect(labels(portMenuItems(listener(), handlers()))).not.toContain('Open in Database');
    const { onOpenDatabase: _omit, ...rest } = handlers();
    expect(labels(portMenuItems(listener({ name: 'sqlservr.exe', port: 1433 }), rest))).not.toContain('Open in Database');
  });
});
