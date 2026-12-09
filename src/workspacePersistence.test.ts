import { describe, expect, it, vi } from 'vitest';
import { TerminalPane } from './pane';
import { PortsPane } from './portsPane';
import type { PaneView } from './paneView';
import type { SavedTab, SavedWorkspace } from './savedWorkspace';
import { TabStore } from './tabStore';
import { openLayout, restore, snapshot, type PersistenceContext } from './workspacePersistence';
import type { WorkspaceSessions } from './workspaceSessions';

// A Ports pane saves no state of its own, so a bare instance is enough for the snapshot to read.
const portsPane = (): PaneView => Object.create(PortsPane.prototype) as PaneView;

/** A terminal with no shell behind it, for the snapshot to read its folder and pty from. */
function terminalPane(): PaneView {
  const pane = Object.create(TerminalPane.prototype) as TerminalPane;
  Object.defineProperties(pane, {
    cwd: { get: () => 'C:/work' },
    ptyId: { get: () => null },
    pty: { get: () => null },
    profile: { get: () => undefined },
    scrollbackId: { value: 'sb1' },
  });
  return pane;
}

function context(
  store: TabStore,
  paneViews: Map<string, PaneView>,
  paneNames: Map<string, string>,
  access: { cliOpened?: Set<string>; agentsAllowed?: Set<string> } = {},
): PersistenceContext {
  let next = 1;
  return {
    store,
    paneViews,
    hosts: new Map(),
    containerShells: new Map(),
    paneNames,
    cliOpened: access.cliOpened ?? new Set(),
    agentsAllowed: access.agentsAllowed ?? new Set(),
    sessions: { saved: () => ({ sessionId: null }) } as unknown as WorkspaceSessions,
    takeId: () => `p${next++}`,
    takeIdFor: () => `v${next++}`,
    terminal: () => undefined,
    createHost: vi.fn(),
    render: vi.fn(),
    mount: vi.fn(),
    buildPane: vi.fn(),
    startPane: vi.fn(),
    openOffscreen: vi.fn(),
    hideTab: vi.fn(),
    expandPane: vi.fn(),
    notify: vi.fn(),
  };
}

describe('pane names in the saved workspace', () => {
  it('saves each named pane with its name and restores it onto the new pane id', () => {
    const store = new TabStore();
    store.state = {
      tabs: [
        {
          id: 't1',
          name: null,
          tree: { kind: 'split', dir: 'row', ratio: 0.5, a: { kind: 'pane', paneId: 'v1' }, b: { kind: 'pane', paneId: 'v2' } },
          focusedId: 'v1',
          collapsed: [],
          panes: ['v1', 'v2'],
        },
      ],
      activeId: 't1',
    };
    const views = new Map([
      ['v1', portsPane()],
      ['v2', portsPane()],
    ]);
    const saved: SavedWorkspace = snapshot(context(store, views, new Map([['v1', 'ports watch']])));
    expect(saved.tabs[0].panes).toEqual([
      { key: 'v1', collapsed: false, kind: 'ports', name: 'ports watch' },
      { key: 'v2', collapsed: false, kind: 'ports' },
    ]);

    const names = new Map<string, string>();
    const ctx = context(new TabStore(), new Map(), names);
    restore(ctx, saved, { resumeSessions: false, scrollback: false, livePtys: [] });
    const [first, second] = ctx.store.state.tabs[0].panes;
    expect(names.get(first)).toBe('ports watch');
    expect(names.has(second)).toBe(false);
  });
});

describe('agent access in the saved workspace', () => {
  function twoTerminals(): TabStore {
    const store = new TabStore();
    store.state = {
      tabs: [
        {
          id: 't1',
          name: null,
          tree: { kind: 'split', dir: 'row', ratio: 0.5, a: { kind: 'pane', paneId: 'p1' }, b: { kind: 'pane', paneId: 'p2' } },
          focusedId: 'p1',
          collapsed: [],
          panes: ['p1', 'p2'],
        },
      ],
      activeId: 't1',
    };
    return store;
  }

  const views = () =>
    new Map([
      ['p1', terminalPane()],
      ['p2', terminalPane()],
    ]);

  function saved(): SavedWorkspace {
    const access = { cliOpened: new Set(['p1']), agentsAllowed: new Set(['p1', 'p2']) };
    return snapshot(context(twoTerminals(), views(), new Map(), access));
  }

  it('saves which terminals a bb command opened and which the user opened to agents', () => {
    const [p1, p2] = saved().tabs[0].panes;
    expect(p1).toMatchObject({ kind: 'terminal', openedByCli: true, agentsAllowed: true });
    expect(p2).toMatchObject({ kind: 'terminal', agentsAllowed: true });
    expect(p2).not.toHaveProperty('openedByCli');
    const none = snapshot(context(twoTerminals(), views(), new Map())).tabs[0].panes[0];
    expect(none).not.toHaveProperty('openedByCli');
    expect(none).not.toHaveProperty('agentsAllowed');
  });

  it('restores both onto the new pane ids', () => {
    const access = { cliOpened: new Set<string>(), agentsAllowed: new Set<string>() };
    const ctx = context(new TabStore(), new Map(), new Map(), access);
    restore(ctx, saved(), { resumeSessions: false, scrollback: false, livePtys: [] });
    const [first, second] = ctx.store.state.tabs[0].panes;
    expect([...access.cliOpened]).toEqual([first]);
    expect([...access.agentsAllowed]).toEqual([first, second]);
  });

  it('never opens the new shells of a layout to agents', () => {
    const tab: SavedTab = saved().tabs[0];
    const access = { cliOpened: new Set<string>(), agentsAllowed: new Set<string>() };
    const ctx = context(new TabStore(), new Map(), new Map(), access);
    openLayout(ctx, tab, 'dev');
    expect(ctx.store.active.panes).toHaveLength(2);
    expect(access.cliOpened.size).toBe(0);
    expect(access.agentsAllowed.size).toBe(0);
  });
});
