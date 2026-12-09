import { describe, expect, it, vi } from 'vitest';
import type { CliAction, CliCommand } from './cli';
import {
  runCliCommand,
  type CliTarget,
  type ContainersTarget,
  type GitTarget,
  type ScratchTarget,
  type ShipTarget,
} from './cliDispatch';
import type { ShowPullResult } from './shipPane';

interface Panes {
  ship?: ShipTarget | null;
  containers?: ContainersTarget | null;
  /** The scratch pads by pane id. */
  pads?: Record<string, ScratchTarget>;
  /** What `openScratch` returns for a new pad. */
  newPad?: string | undefined;
  /** What `openLocalBrowser` returns for a new Local Browser pane. */
  browser?: string | undefined;
}

function fake(paneId: string | null = 'p3', panes: Panes = {}) {
  const calls: unknown[][] = [];
  const rec =
    (name: string) =>
    (...args: unknown[]) => {
      calls.push([name, ...args]);
    };
  const git: GitTarget = { showFileHistory: rec('showFileHistory'), showCommit: rec('showCommit') };
  const target: CliTarget = {
    terminalForPty: (id) => {
      calls.push(['terminalForPty', id]);
      return paneId;
    },
    anchorOn: rec('anchorOn'),
    showFiles: rec('showFiles'),
    showGit: (...args) => {
      calls.push(['showGit', ...args]);
      return git;
    },
    showSearch: rec('showSearch'),
    openScratch: (...args) => {
      calls.push(['openScratch', ...args]);
      return 'newPad' in panes ? panes.newPad : 'v8';
    },
    scratchPad: (id) => {
      calls.push(['scratchPad', id]);
      return panes.pads?.[id] ?? null;
    },
    setPaneName: (id, name) => {
      calls.push(['setPaneName', id, name]);
      return true;
    },
    paneTitle: (id) => (id === 'v8' ? 'Scratch' : `Title of ${id}`),
    openTerminal: rec('openTerminal'),
    openInEditor: rec('openInEditor'),
    openShip: (...args) => {
      calls.push(['openShip', ...args]);
      return panes.ship ?? null;
    },
    openPorts: rec('openPorts'),
    openContainers: () => {
      calls.push(['openContainers']);
      return panes.containers ?? null;
    },
    openLocalBrowser: (...args) => {
      calls.push(['openLocalBrowser', ...args]);
      return 'browser' in panes ? panes.browser : 'v12';
    },
    openDatabase: rec('openDatabase'),
    reply: rec('reply'),
  };
  return { target, calls };
}

const cmd = (action: CliAction, collapsed = false, tab = false): CliCommand => ({ ptyId: 7, collapsed, tab, action });
const replying = (action: CliAction): CliCommand => ({ ...cmd(action), replyId: 'r1' });
const replies = (calls: unknown[][]) => calls.filter((c) => c[0] === 'reply');

describe('runCliCommand', () => {
  it('opens a folder in Files without a selection', () => {
    const { target, calls } = fake();
    runCliCommand(cmd({ kind: 'open', path: 'C:/r/docs', isDir: true, root: 'C:/r' }), target);
    expect(calls).toEqual([
      ['terminalForPty', 7],
      ['anchorOn', 'p3'],
      ['showFiles', { root: 'C:/r', folder: 'C:/r/docs', select: undefined }, { collapsed: false }],
    ]);
  });

  it('opens a file by showing its folder and selecting it', () => {
    const { target, calls } = fake();
    runCliCommand(cmd({ kind: 'open', path: 'C:/r/docs/a.md', isDir: false, root: 'C:/r' }, true), target);
    expect(calls[calls.length - 1]).toEqual([
      'showFiles',
      { root: 'C:/r', folder: 'C:/r/docs', select: 'C:/r/docs/a.md' },
      { collapsed: true },
    ]);
  });

  it('edits with a line and without, never touching a pane', () => {
    const a = fake();
    runCliCommand(cmd({ kind: 'edit', path: 'C:/r/a.rs', line: 12 }), a.target);
    expect(a.calls).toEqual([['openInEditor', 'C:/r/a.rs', 12]]);
    const b = fake();
    runCliCommand(cmd({ kind: 'edit', path: 'C:/r/a.rs', line: null }), b.target);
    expect(b.calls).toEqual([['openInEditor', 'C:/r/a.rs', undefined]]);
  });

  it('shows git for the root', () => {
    const { target, calls } = fake();
    runCliCommand(cmd({ kind: 'git', root: 'C:/r' }, true), target);
    expect(calls).toEqual([
      ['terminalForPty', 7],
      ['anchorOn', 'p3'],
      ['showGit', 'C:/r', { collapsed: true }],
    ]);
  });

  it('searches with and without a query', () => {
    const a = fake();
    runCliCommand(cmd({ kind: 'search', root: 'C:/r', query: 'TODO' }), a.target);
    expect(a.calls[a.calls.length - 1]).toEqual(['showSearch', 'C:/r', 'TODO', { collapsed: false }]);
    const b = fake();
    runCliCommand(cmd({ kind: 'search', root: 'C:/r', query: null }), b.target);
    expect(b.calls[b.calls.length - 1]).toEqual(['showSearch', 'C:/r', '', { collapsed: false }]);
    const c = fake();
    runCliCommand(cmd({ kind: 'search', root: 'C:/r' }), c.target);
    expect(c.calls[c.calls.length - 1]).toEqual(['showSearch', 'C:/r', '', { collapsed: false }]);
  });

  it('opens a scratch pad with the text', () => {
    const { target, calls } = fake();
    runCliCommand(cmd({ kind: 'scratch', text: 'hi\nthere' }), target);
    expect(calls).toEqual([
      ['terminalForPty', 7],
      ['anchorOn', 'p3'],
      ['openScratch', 'hi\nthere', { collapsed: false }],
    ]);
  });

  it('names a new scratch pad and replies with its id and title', async () => {
    const { target, calls } = fake();
    await runCliCommand(replying({ kind: 'scratch', text: 'hi', title: 'Draft email' }), target);
    expect(calls).toEqual([
      ['terminalForPty', 7],
      ['anchorOn', 'p3'],
      ['openScratch', 'hi', { collapsed: false }],
      ['setPaneName', 'v8', 'Draft email'],
      ['reply', 'r1', { ok: true, id: 'v8', title: 'Scratch', created: true, wrote: true }],
    ]);
    const bare = fake();
    await runCliCommand(replying({ kind: 'scratch', text: '' }), bare.target);
    expect(bare.calls.some((c) => c[0] === 'setPaneName')).toBe(false);
    expect(replies(bare.calls)).toEqual([['reply', 'r1', { ok: true, id: 'v8', title: 'Scratch', created: true, wrote: false }]]);
  });

  it('replies that a new pad had no room', async () => {
    const { target, calls } = fake('p3', { newPad: undefined });
    await runCliCommand(replying({ kind: 'scratch', text: 'hi' }), target);
    expect(replies(calls)).toEqual([['reply', 'r1', { ok: false, message: 'There was no room to open a scratch pad.' }]]);
  });

  it('appends to the pad it was aimed at, without needing the calling pane or opening anything', async () => {
    const append = vi.fn(async () => true);
    const { target, calls } = fake(null, { pads: { v2: { append } } });
    await runCliCommand(replying({ kind: 'scratch', text: 'P.S.', to: 'v2', title: 'Final' }), target);
    expect(append).toHaveBeenCalledWith('P.S.');
    expect(calls).toEqual([
      ['scratchPad', 'v2'],
      ['setPaneName', 'v2', 'Final'],
      ['reply', 'r1', { ok: true, id: 'v2', title: 'Title of v2', created: false, wrote: true }],
    ]);
  });

  it('only renames the pad it was aimed at when there is no text', async () => {
    const append = vi.fn(async () => true);
    const { target, calls } = fake(null, { pads: { v2: { append } } });
    await runCliCommand(replying({ kind: 'scratch', text: '', to: 'v2', title: 'Final' }), target);
    expect(append).not.toHaveBeenCalled();
    expect(replies(calls)).toEqual([['reply', 'r1', { ok: true, id: 'v2', title: 'Title of v2', created: false, wrote: false }]]);
  });

  it('replies with an error when the pad is gone or will not take the text, leaving its name alone', async () => {
    const gone = fake(null);
    await runCliCommand(replying({ kind: 'scratch', text: 'x', to: 'v2', title: 'T' }), gone.target);
    expect(replies(gone.calls)).toEqual([['reply', 'r1', { ok: false, message: 'That scratch pad is no longer open.' }]]);
    const refused = fake(null, { pads: { v2: { append: async () => false } } });
    await runCliCommand(replying({ kind: 'scratch', text: 'x', to: 'v2', title: 'T' }), refused.target);
    const [[, , result]] = replies(refused.calls) as [[string, string, { ok: boolean; message?: string }]];
    expect(result.ok).toBe(false);
    expect(result.message).toContain('could not take the text');
    expect(refused.calls.some((c) => c[0] === 'setPaneName')).toBe(false);
  });

  it('opens a terminal in the folder, with the command when given', () => {
    const a = fake();
    runCliCommand(cmd({ kind: 'term', cwd: 'C:/r' }), a.target);
    expect(a.calls).toEqual([
      ['terminalForPty', 7],
      ['anchorOn', 'p3'],
      ['openTerminal', 'C:/r', undefined, { collapsed: false }],
    ]);
    const b = fake();
    runCliCommand(cmd({ kind: 'term', cwd: 'C:/r', command: 'npm run dev' }, true), b.target);
    expect(b.calls[b.calls.length - 1]).toEqual(['openTerminal', 'C:/r', 'npm run dev', { collapsed: true }]);
  });

  it('asks for a new tab instead of a split when tab is set', () => {
    const { target, calls } = fake();
    runCliCommand(cmd({ kind: 'git', root: 'C:/r' }, false, true), target);
    expect(calls).toEqual([
      ['terminalForPty', 7],
      ['anchorOn', 'p3'],
      ['showGit', 'C:/r', { tab: true }],
    ]);
  });

  it('drops pane-opening commands for an unknown pty', () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    for (const action of [
      { kind: 'open', path: 'C:/r', isDir: true, root: 'C:/r' },
      { kind: 'git', root: 'C:/r' },
      { kind: 'search', root: 'C:/r' },
      { kind: 'scratch', text: 'x' },
      { kind: 'term', cwd: 'C:/r' },
    ] as CliAction[]) {
      const { target, calls } = fake(null);
      runCliCommand(cmd(action), target);
      expect(calls).toEqual([['terminalForPty', 7]]);
    }
    expect(warn).toHaveBeenCalledTimes(5);
    warn.mockRestore();
  });

  it('opens Ship, Ports, and Containers app-wide, even for an unknown pty', () => {
    const { target, calls } = fake(null);
    runCliCommand(cmd({ kind: 'ship', root: 'C:/r' }), target);
    runCliCommand(cmd({ kind: 'ship' }), target);
    runCliCommand(cmd({ kind: 'ports' }), target);
    runCliCommand(cmd({ kind: 'containers' }), target);
    expect(calls).toEqual([['openShip', 'C:/r'], ['openShip', null], ['openPorts'], ['openContainers']]);
  });

  it('opens a Local Browser beside the calling pane, or in a tab', () => {
    const { target, calls } = fake();
    runCliCommand(cmd({ kind: 'browse', url: 'http://localhost:5199/' }, true), target);
    runCliCommand(cmd({ kind: 'browse' }, false, true), target);
    expect(calls.filter((c) => c[0] === 'openLocalBrowser')).toEqual([
      ['openLocalBrowser', 'http://localhost:5199/', 'p3', { collapsed: true }],
      ['openLocalBrowser', null, 'p3', { tab: true }],
    ]);
  });

  it('replies with the new Local Browser pane for bb browse --shot to capture', async () => {
    const { target, calls } = fake();
    await runCliCommand({ ...cmd({ kind: 'browse', url: 'http://localhost:5199/' }, false, true), replyId: 'r1' }, target);
    expect(calls.filter((c) => c[0] === 'openLocalBrowser')).toEqual([
      ['openLocalBrowser', 'http://localhost:5199/', 'p3', { tab: true }],
    ]);
    expect(replies(calls)).toEqual([['reply', 'r1', { ok: true, id: 'v12' }]]);
    const none = fake('p3', { browser: undefined });
    await runCliCommand(replying({ kind: 'browse', url: 'http://localhost:5199/' }), none.target);
    expect(replies(none.calls)).toEqual([['reply', 'r1', { ok: false, message: 'No Local Browser pane could be opened.' }]]);
  });

  it('passes a file:/// url from bb browse through unchanged', () => {
    const { target, calls } = fake();
    runCliCommand(cmd({ kind: 'browse', url: 'file:///C:/x/a.html' }, false, true), target);
    expect(calls.filter((c) => c[0] === 'openLocalBrowser')).toEqual([
      ['openLocalBrowser', 'file:///C:/x/a.html', 'p3', { tab: true }],
    ]);
  });

  it('drops browse when no pane runs the pty', () => {
    const { target, calls } = fake(null);
    vi.spyOn(console, 'warn').mockImplementation(() => {});
    runCliCommand(cmd({ kind: 'browse', url: 'http://localhost:1/' }), target);
    expect(calls.some((c) => c[0] === 'openLocalBrowser')).toBe(false);
  });

  it('opens a Database pane beside the calling pane with its SQL and run flag', () => {
    const { target, calls } = fake();
    runCliCommand(cmd({ kind: 'database', connectionId: 'c1', sql: 'select 1', run: true }, false, true), target);
    runCliCommand(cmd({ kind: 'database', connectionId: 'c2', run: false }, true), target);
    expect(calls.filter((c) => c[0] === 'openDatabase')).toEqual([
      ['openDatabase', 'c1', 'select 1', true, { tab: true }],
      ['openDatabase', 'c2', null, false, { collapsed: true }],
    ]);
  });

  it('still runs edit when the pty is unknown', () => {
    const { target, calls } = fake(null);
    runCliCommand(cmd({ kind: 'edit', path: 'C:/r/a.rs' }), target);
    expect(calls).toEqual([['openInEditor', 'C:/r/a.rs', undefined]]);
  });

  it('opens a file with a line range', () => {
    const { target, calls } = fake();
    const range = { start: 10, end: 20 };
    runCliCommand(cmd({ kind: 'open', path: 'C:/r/a.rs', isDir: false, root: 'C:/r', range }), target);
    expect(calls[calls.length - 1]).toEqual([
      'showFiles',
      { root: 'C:/r', folder: 'C:/r', select: 'C:/r/a.rs', range },
      { collapsed: false },
    ]);
  });

  it('shows a file history and a commit in the Git pane for the repo', () => {
    const { target, calls } = fake();
    runCliCommand(cmd({ kind: 'gitLog', root: 'C:/r', path: 'C:/r/src/a.rs' }, false, true), target);
    runCliCommand(cmd({ kind: 'gitShow', root: 'C:/r', hash: 'abc123' }), target);
    expect(calls.filter((c) => c[0] !== 'terminalForPty' && c[0] !== 'anchorOn')).toEqual([
      ['showGit', 'C:/r', { tab: true }],
      ['showFileHistory', 'C:/r/src/a.rs'],
      ['showGit', 'C:/r', { collapsed: false }],
      ['showCommit', 'abc123'],
    ]);
  });

  it('answers nothing for a command without a reply id', async () => {
    const { target, calls } = fake();
    await runCliCommand(cmd({ kind: 'git', root: 'C:/r' }), target);
    expect(replies(calls)).toEqual([]);
  });

  it('answers ok for a fire-and-forget command that carried a reply id', async () => {
    const { target, calls } = fake();
    await runCliCommand(replying({ kind: 'ports' }), target);
    expect(replies(calls)).toEqual([['reply', 'r1', { ok: true }]]);
  });

  it('answers a dropped command so the core does not wait out its timeout', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const { target, calls } = fake(null);
    await runCliCommand(replying({ kind: 'term', cwd: 'C:/r' }), target);
    expect(replies(calls)).toEqual([['reply', 'r1', { ok: false, message: 'The pane that ran bb is no longer open.' }]]);
    warn.mockRestore();
  });

  it('shows a pull request and replies with what the Ship pane found', async () => {
    const found: ShowPullResult = { found: true, number: 12, title: 'Fix it', state: 'open' };
    const showPull = vi.fn(async () => found);
    const { target, calls } = fake(null, { ship: { showPull } });
    await runCliCommand(replying({ kind: 'shipPull', root: 'C:/r', number: 12 }), target);
    expect(showPull).toHaveBeenCalledWith(12);
    expect(calls).toEqual([
      ['openShip', 'C:/r'],
      ['reply', 'r1', { ok: true, number: 12, title: 'Fix it', state: 'open' }],
    ]);
  });

  it("replies with the Ship pane's own message when the pull request is not found", async () => {
    const missing: ShowPullResult = { found: false, reason: 'missing', message: 'Not in the 50 most recent.' };
    const { target, calls } = fake(null, { ship: { showPull: async () => missing } });
    await runCliCommand(replying({ kind: 'shipPull', root: 'C:/r', number: 9999 }), target);
    expect(replies(calls)).toEqual([['reply', 'r1', { ok: false, message: 'Not in the 50 most recent.' }]]);
    const none = fake(null);
    await runCliCommand(replying({ kind: 'shipPull', root: 'C:/r', number: 1 }), none.target);
    expect(replies(none.calls)).toEqual([['reply', 'r1', { ok: false, message: 'The Ship pane could not be shown.' }]]);
  });

  it("opens a container's logs and replies whether the pane found it", async () => {
    const showLogs = vi.fn(async () => true);
    const a = fake(null, { containers: { showLogs } });
    await runCliCommand(replying({ kind: 'containerLogs', engine: 'docker', id: 'abc' }), a.target);
    expect(showLogs).toHaveBeenCalledWith('docker', 'abc');
    expect(a.calls).toEqual([['openContainers'], ['reply', 'r1', { ok: true }]]);
    const b = fake(null, { containers: { showLogs: async () => false } });
    await runCliCommand(replying({ kind: 'containerLogs', engine: 'podman', id: 'x' }), b.target);
    const [[, , result]] = replies(b.calls) as [[string, string, { ok: boolean; message?: string }]];
    expect(result.ok).toBe(false);
    expect(result.message).toContain('does not list that container');
  });

  it('replies with a fixed message when a pane method throws, keeping the error in the console', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const { target, calls } = fake(null, {
      ship: {
        showPull: async () => {
          throw new Error('secret-argument');
        },
      },
    });
    await runCliCommand(replying({ kind: 'shipPull', root: 'C:/r', number: 3 }), target);
    const text = JSON.stringify(replies(calls));
    expect(text).toContain('"ok":false');
    expect(text).not.toContain('secret-argument');
    warn.mockRestore();
  });
});
