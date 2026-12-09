import { describe, expect, it } from 'vitest';
import type { Layout } from './layout';
import {
  EMPTY_WORKSPACE,
  parseSavedTab,
  parseSavedWorkspace,
  pruneLayout,
  remapLayout,
  resumeCommand,
} from './savedWorkspace';

const pane = (paneId: string): Layout => ({ kind: 'pane', paneId });
const row = (a: Layout, b: Layout, ratio = 0.5): Layout => ({ kind: 'split', dir: 'row', ratio, a, b });
const term = (key: string, collapsed = false, sessionId: string | null = null) => ({
  key,
  kind: 'terminal' as const,
  cwd: `/c/${key}`,
  collapsed,
  sessionId,
});
const scratch = (key: string, collapsed = false, scratchId: string | null = null) => ({
  key,
  kind: 'scratch' as const,
  collapsed,
  scratchId,
});
const files = (key: string, collapsed = false, selected: string | null = null) => ({
  key,
  kind: 'files' as const,
  collapsed,
  folder: `/c/${key}`,
  selected,
});
/** A version 1 or 2 `terminals` entry, which has no kind. */
const legacy = (key: string, collapsed = false, sessionId: string | null = null) => ({
  key,
  cwd: `/c/${key}`,
  collapsed,
  sessionId,
});

describe('parseSavedTab', () => {
  it('round-trips a valid tab of both kinds', () => {
    const tab = {
      name: 'Dev',
      panes: [term('a'), scratch('b', false, 'f1e2-d3c4'), term('c', true, 'abc-123'), scratch('d', true)],
      layout: row(pane('a'), pane('b'), 0.3),
      focused: 'b',
    };
    expect(parseSavedTab(tab)).toEqual(tab);
  });

  it('round-trips a Local Browser pane and repairs bad fields', () => {
    const saved = {
      key: 'a',
      collapsed: false,
      kind: 'browser',
      url: 'http://127.0.0.1:5199/p1',
      devtools: { open: true, tab: 'network', height: 200, split: true, splitRatio: 0.4 },
      device: 'phone:rotated',
    };
    const tab = { name: null, panes: [saved], layout: pane('a'), focused: 'a' };
    expect(parseSavedTab(tab)).toEqual(tab);
    const bad = { key: 'a', collapsed: false, kind: 'browser', url: 5, devtools: 'x', device: 3 };
    expect(parseSavedTab({ panes: [bad], layout: pane('a'), focused: 'a' })?.panes[0]).toEqual({
      key: 'a',
      collapsed: false,
      kind: 'browser',
      url: null,
      devtools: { open: false, tab: 'console', height: expect.any(Number), split: true, splitRatio: 0.5 },
      device: '',
    });
  });

  it('round-trips a Files pane, defaulting selected to null', () => {
    const tab = {
      name: null,
      panes: [files('a', false, '/c/a/readme.md'), files('b', true)],
      layout: pane('a'),
      focused: 'a',
    };
    expect(parseSavedTab(tab)).toEqual(tab);
    const { selected: _s, ...noSel } = files('a');
    expect(parseSavedTab({ panes: [{ ...noSel, selected: 3 }], layout: pane('a'), focused: 'a' })?.panes[0]).toEqual(
      files('a'),
    );
  });

  it('keeps a Files pane root only when it is a string', () => {
    const withRoot = { ...files('a'), folder: '/c/a/sub', root: '/c/a' };
    expect(parseSavedTab({ panes: [withRoot], layout: pane('a'), focused: 'a' })?.panes[0]).toEqual(withRoot);
    expect(parseSavedTab({ panes: [{ ...files('a'), root: 7 }], layout: pane('a'), focused: 'a' })?.panes[0]).toEqual(
      files('a'),
    );
  });

  it('round-trips a Files pane expanded flag', () => {
    const expanded = { ...files('a', false, '/c/a/readme.md'), expanded: true };
    const collapsed = { ...files('b', false, '/c/b/readme.md'), expanded: false };
    expect(parseSavedTab({ panes: [expanded, collapsed], layout: row(pane('a'), pane('b')), focused: 'a' })?.panes).toEqual([
      expanded,
      collapsed,
    ]);
  });

  it('leaves the Files pane expanded flag off unless it is a boolean', () => {
    const absent = parseSavedTab({ panes: [files('a')], layout: pane('a'), focused: 'a' })?.panes[0];
    expect(absent).toEqual(files('a'));
    expect(absent && 'expanded' in absent).toBe(false);
    for (const bad of ['yes', 1]) {
      const r = parseSavedTab({ panes: [{ ...files('a'), expanded: bad }], layout: pane('a'), focused: 'a' })?.panes[0];
      expect(r).toEqual(files('a'));
      expect(r && 'expanded' in r).toBe(false);
    }
  });

  it('round-trips a Files pane sort, falling back to the default when malformed', () => {
    const sorted = { ...files('a'), sort: { key: 'name' as const, desc: true } };
    expect(parseSavedTab({ panes: [sorted], layout: pane('a'), focused: 'a' })?.panes[0]).toEqual(sorted);
    const bad = parseSavedTab({ panes: [{ ...files('a'), sort: { key: 'size' } }], layout: pane('a'), focused: 'a' });
    expect(bad?.panes[0]).toEqual({ ...files('a'), sort: { key: 'modified', desc: true } });
  });

  it('round-trips a Files pane tree, dropping an unknown view and bad folder keys', () => {
    const tree = { ...files('a'), view: 'tree' as const, openFolders: ['src', 'src/ui'] };
    expect(parseSavedTab({ panes: [tree], layout: pane('a'), focused: 'a' })?.panes[0]).toEqual(tree);
    const bad = { ...files('a'), view: 'list', openFolders: ['src', 3, '', '../up'] };
    expect(parseSavedTab({ panes: [bad], layout: pane('a'), focused: 'a' })?.panes[0]).toEqual({ ...files('a'), openFolders: ['src'] });
  });

  it('round-trips the hidden columns of a Files pane, dropping unknown and repeated ones', () => {
    const hiding = { ...files('a'), hiddenColumns: ['size' as const, 'modified' as const] };
    expect(parseSavedTab({ panes: [hiding], layout: pane('a'), focused: 'a' })?.panes[0]).toEqual(hiding);
    const bad = { ...files('a'), hiddenColumns: ['modified', 'owner', 'modified'] };
    expect(parseSavedTab({ panes: [bad], layout: pane('a'), focused: 'a' })?.panes[0]).toEqual({
      ...files('a'),
      hiddenColumns: ['modified'],
    });
    const none = { ...files('a'), hiddenColumns: ['owner'] };
    expect(parseSavedTab({ panes: [none], layout: pane('a'), focused: 'a' })?.panes[0]).toEqual(files('a'));
  });

  it('drops a Files pane with no folder', () => {
    const { folder: _f, ...bad } = files('b');
    const r = parseSavedTab({ panes: [term('a'), bad], layout: row(pane('a'), pane('b')), focused: 'a' });
    expect(r?.panes).toEqual([term('a')]);
    expect(r?.layout).toEqual(pane('a'));
  });

  it('round-trips a Git pane and drops one with no root', () => {
    const tab = {
      name: null,
      panes: [{ key: 'a', kind: 'git' as const, collapsed: false, root: '/c/a' }, term('b')],
      layout: row(pane('a'), pane('b')),
      focused: 'a',
    };
    expect(parseSavedTab(tab)).toEqual(tab);
    const r = parseSavedTab({
      panes: [term('a'), { key: 'b', kind: 'git', collapsed: false }],
      layout: row(pane('a'), pane('b')),
      focused: 'a',
    });
    expect(r?.panes).toEqual([term('a')]);
    expect(r?.layout).toEqual(pane('a'));
  });

  it('keeps a Git pane on its Branches tab and drops an unknown tab', () => {
    const git = (tab?: unknown) => ({ key: 'a', kind: 'git', collapsed: false, root: '/c/a', ...(tab !== undefined && { tab }) });
    const parse = (p: object) => parseSavedTab({ panes: [p], layout: pane('a'), focused: 'a' })?.panes[0];
    expect(parse(git('branches'))).toEqual(git('branches'));
    expect(parse(git('bogus'))).toEqual(git());
    expect(parse(git())).toEqual(git());
  });

  it('round-trips a Ship pane with and without its tab, and drops one with no root', () => {
    const ship = (tab?: unknown) => ({ key: 'a', kind: 'ship', collapsed: false, root: '/c/a', ...(tab !== undefined && { tab }) });
    const parse = (p: object) => parseSavedTab({ panes: [p], layout: pane('a'), focused: 'a' })?.panes[0];
    expect(parse(ship())).toEqual(ship());
    expect(parse(ship('pulls'))).toEqual(ship('pulls'));
    expect(parse(ship('bogus'))).toEqual(ship());
    // Pipelines is the default, so it saves as no tab.
    expect(parse(ship('pipelines'))).toEqual(ship());
    // Every branch is the default, so only a true thisBranch survives.
    expect(parse({ ...ship(), thisBranch: true })).toEqual({ ...ship(), thisBranch: true });
    expect(parse({ ...ship(), thisBranch: false })).toEqual(ship());
    expect(parse({ ...ship(), thisBranch: 'yes' })).toEqual(ship());
    expect(parse({ ...ship(), thisBranchPulls: true })).toEqual({ ...ship(), thisBranchPulls: true });
    expect(parse({ ...ship(), thisBranchPulls: 1 })).toEqual(ship());
    // Open only is the default, so only a true allPulls survives.
    expect(parse({ ...ship(), allPulls: true })).toEqual({ ...ship(), allPulls: true });
    expect(parse({ ...ship(), allPulls: false })).toEqual(ship());
  });

  it('loads a pane saved with the old forge kind as a Ship pane', () => {
    const parse = (p: object) => parseSavedTab({ panes: [p], layout: pane('a'), focused: 'a' })?.panes[0];
    expect(parse({ key: 'a', kind: 'forge', collapsed: false, root: '/c/a', tab: 'pulls' })).toEqual({
      key: 'a',
      kind: 'ship',
      collapsed: false,
      root: '/c/a',
      tab: 'pulls',
    });
  });

  it('loads a rootless Ship pane as Overview, and an empty root as Overview too', () => {
    const overview = { key: 'a', kind: 'ship', collapsed: false };
    const parse = (p: object) => parseSavedTab({ panes: [p], layout: pane('a'), focused: 'a' })?.panes[0];
    expect(parse(overview)).toEqual(overview);
    expect(parse({ ...overview, root: '' })).toEqual(overview);
    expect(parse({ ...overview, root: 7 })).toEqual(overview);
    // The drilldown fields load unchanged, so a pane that drills in again keeps its last tab.
    const kept = { ...overview, tab: 'pulls', thisBranch: true, thisBranchPulls: true, allPulls: true };
    expect(parse(kept)).toEqual(kept);
    expect(parseSavedTab({ panes: [{ ...overview, collapsed: 'no' }], layout: null, focused: null })?.panes).toEqual([]);
  });

  it('loads an old Ship pane with a root as drilled in, and a remote target key as its root', () => {
    const old = { key: 'a', kind: 'ship', collapsed: false, root: '/c/a', tab: 'pulls', allPulls: true };
    expect(parseSavedTab({ panes: [old], layout: pane('a'), focused: 'a' })?.panes[0]).toEqual(old);
    const remote = {
      key: 'a',
      kind: 'ship',
      collapsed: false,
      root: 'remote:bitbucket.org/keysys/kweb',
      thisBranch: true,
    };
    expect(parseSavedTab({ panes: [remote], layout: pane('a'), focused: 'a' })?.panes[0]).toEqual(remote);
  });

  it('round-trips a Search pane, defaulting bad options and a missing query, and drops one with no root', () => {
    const search = {
      key: 'a',
      kind: 'search' as const,
      collapsed: false,
      root: '/c/a',
      query: 'todo',
      options: { caseSensitive: true, wholeWord: true, regex: false, include: '*.ts' },
    };
    const tab = { name: null, panes: [search, term('b')], layout: row(pane('a'), pane('b')), focused: 'a' };
    expect(parseSavedTab(tab)).toEqual(tab);

    const loose = parseSavedTab({
      ...tab,
      panes: [{ ...search, query: 7, options: 'bad' }, term('b')],
    });
    expect(loose?.panes[0]).toEqual({
      ...search,
      query: '',
      options: { caseSensitive: false, wholeWord: false, regex: false, include: '' },
    });

    const { root: _r, ...noRoot } = search;
    const r = parseSavedTab({ ...tab, panes: [noRoot, term('b')] });
    expect(r?.panes).toEqual([term('b')]);
    expect(r?.layout).toEqual(pane('b'));
  });

  it('drops the per-pane codeColors an older version saved', () => {
    const entries = [
      { key: 'a', kind: 'files', collapsed: false, folder: '/c/a', selected: null },
      { key: 'a', kind: 'git', collapsed: false, root: '/c/a' },
      {
        key: 'a',
        kind: 'search',
        collapsed: false,
        root: '/c/a',
        query: '',
        options: { caseSensitive: false, wholeWord: false, regex: false, include: '' },
      },
    ];
    const parse = (p: object) => parseSavedTab({ panes: [p], layout: pane('a'), focused: 'a' })?.panes[0];
    for (const e of entries) {
      expect(parse(e)).toEqual(e);
      expect(parse({ ...e, codeColors: 'plain' })).toEqual(e);
    }
  });

  it('round-trips a Containers pane', () => {
    const tab = {
      name: null,
      panes: [{ key: 'a', kind: 'containers' as const, collapsed: false }, term('b')],
      layout: row(pane('a'), pane('b')),
      focused: 'a',
    };
    expect(parseSavedTab(tab)).toEqual(tab);
  });

  it('reads a version 2 tab of terminals as terminal panes', () => {
    const r = parseSavedTab({
      name: null,
      terminals: [legacy('a'), legacy('b', true, 'abc-1')],
      layout: pane('a'),
      focused: 'a',
    });
    expect(r?.panes).toEqual([term('a'), term('b', true, 'abc-1')]);
  });

  it('rejects a non-object or missing panes and terminals', () => {
    expect(parseSavedTab(null)).toBeNull();
    expect(parseSavedTab([])).toBeNull();
    expect(parseSavedTab({ terminals: 'no' })).toBeNull();
    expect(parseSavedTab({ panes: 'no' })).toBeNull();
    expect(parseSavedTab({ layout: null })).toBeNull();
  });

  it('treats a blank or non-string name as null', () => {
    const base = { panes: [term('a')], layout: pane('a'), focused: 'a' };
    expect(parseSavedTab({ ...base, name: '  ' })?.name).toBeNull();
    expect(parseSavedTab({ ...base, name: 3 })?.name).toBeNull();
    expect(parseSavedTab({ ...base, name: ' Dev ' })?.name).toBe('Dev');
  });

  it('keeps a pane name of any kind, normalized, and leaves a blank or non-string one out', () => {
    const r = parseSavedTab({
      name: null,
      panes: [
        { ...term('a'), name: '  api   server ' },
        { ...scratch('b'), name: 'notes' },
        { ...files('c'), name: '   ' },
        { ...term('d'), name: 7 },
        { ...term('e'), name: 'x'.repeat(120) },
      ],
      layout: row(pane('a'), pane('b')),
      focused: 'a',
    });
    expect(r?.panes.map((p) => p.name)).toEqual(['api server', 'notes', undefined, undefined, 'x'.repeat(80)]);
    expect(r?.panes[2]).not.toHaveProperty('name');
  });

  it('keeps a terminal open to agents only when its flag is exactly true', () => {
    const r = parseSavedTab({
      name: null,
      panes: [
        { ...term('a'), openedByCli: true, agentsAllowed: true },
        { ...term('b'), openedByCli: 'yes', agentsAllowed: 1 },
        { ...scratch('c'), openedByCli: true, agentsAllowed: true },
      ],
      layout: row(pane('a'), pane('b')),
      focused: 'a',
    });
    expect(r?.panes[0]).toMatchObject({ openedByCli: true, agentsAllowed: true });
    for (const p of r?.panes.slice(1) ?? []) {
      expect(p).not.toHaveProperty('openedByCli');
      expect(p).not.toHaveProperty('agentsAllowed');
    }
  });

  it('drops malformed and duplicate panes', () => {
    const r = parseSavedTab({
      panes: [
        term('a'),
        { key: 'b', kind: 'terminal' },
        7,
        { ...term('a'), cwd: '/other' },
        { ...term('c'), key: '' },
        { ...scratch('d'), collapsed: 'no' },
      ],
      layout: null,
      focused: null,
    });
    expect(r?.panes).toEqual([{ ...term('a'), collapsed: true }]);
  });

  it('drops a pane of unknown or missing kind and prunes its leaf', () => {
    const r = parseSavedTab({
      panes: [term('a'), { key: 'b', kind: 'telescope', collapsed: false }, legacy('c'), term('d')],
      layout: row(pane('a'), row(pane('b'), row(pane('c'), pane('d')))),
      focused: 'b',
    });
    expect(r?.panes.map((p) => p.key)).toEqual(['a', 'd']);
    expect(r?.layout).toEqual(row(pane('a'), pane('d')));
    expect(r?.focused).toBe('a');
  });

  it('drops a kind named only by an inherited property', () => {
    const r = parseSavedTab({ panes: [{ key: 'a', kind: 'toString', collapsed: false }], layout: null, focused: null });
    expect(r?.panes).toEqual([]);
  });

  it('drops layout leaves with unknown keys and collapses the tree', () => {
    const r = parseSavedTab({
      panes: [term('a'), term('b')],
      layout: row(pane('a'), row(pane('ghost'), pane('b'))),
      focused: 'a',
    });
    expect(r?.layout).toEqual(row(pane('a'), pane('b')));
  });

  it('keeps one leaf for a duplicated key', () => {
    const r = parseSavedTab({
      panes: [term('a'), term('b')],
      layout: row(pane('a'), row(pane('b'), pane('a'))),
      focused: null,
    });
    expect(r?.layout).toEqual(row(pane('b'), pane('a')));
  });

  it('yields a null layout when every leaf is unknown', () => {
    const r = parseSavedTab({
      panes: [term('a')],
      layout: pane('ghost'),
      focused: 'ghost',
    });
    expect(r?.layout).toBeNull();
    expect(r?.focused).toBeNull();
    expect(r?.panes[0].collapsed).toBe(true);
  });

  it('collapses panes absent from the layout and expands those in it', () => {
    const r = parseSavedTab({
      panes: [term('a', false), scratch('b', true), scratch('c', false)],
      layout: pane('b'),
      focused: 'b',
    });
    expect(r?.panes).toEqual([term('a', true), scratch('b', false), scratch('c', true)]);
  });

  it('moves focus to the first leaf unless it names an expanded pane', () => {
    const base = {
      panes: [term('a'), term('b'), term('c', true)],
      layout: row(pane('a'), pane('b')),
    };
    expect(parseSavedTab({ ...base, focused: 'b' })?.focused).toBe('b');
    expect(parseSavedTab({ ...base, focused: 'c' })?.focused).toBe('a');
    expect(parseSavedTab({ ...base, focused: 'zzz' })?.focused).toBe('a');
    expect(parseSavedTab({ ...base, focused: 5 })?.focused).toBe('a');
  });

  it('treats malformed layouts as null without throwing', () => {
    const panes = [term('a'), term('b')];
    const bad: unknown[] = [
      { kind: 'split', dir: 'diagonal', ratio: 0.5, a: pane('a'), b: pane('b') },
      { kind: 'split', dir: 'row', ratio: 1.5, a: pane('a'), b: pane('b') },
      { kind: 'split', dir: 'row', ratio: 0, a: pane('a'), b: pane('b') },
      { kind: 'split', dir: 'row', ratio: 'x', a: pane('a'), b: pane('b') },
      { kind: 'split', dir: 'row', ratio: 0.5, a: pane('a') },
      { kind: 'pane' },
      { kind: 'pane', paneId: 3 },
      { kind: 'blob' },
      'layout',
    ];
    for (const layout of bad) {
      const r = parseSavedTab({ panes, layout, focused: 'a' });
      expect(r?.layout).toBeNull();
      expect(r?.panes.every((p) => p.collapsed)).toBe(true);
    }
  });

  const ids: [unknown, string | null][] = [
    ['0a1B-2c', '0a1B-2c'],
    ['a'.repeat(64), 'a'.repeat(64)],
    ['a'.repeat(65), null],
    ['', null],
    ['abc; rm -rf /', null],
    ['abc\n', null],
    ['../x', null],
    ['a b', null],
    [42, null],
    [null, null],
    [undefined, null],
  ];

  it('filters sessionId to the safe alphabet', () => {
    for (const [input, expected] of ids) {
      const r = parseSavedTab({ panes: [{ ...term('a'), sessionId: input }], layout: null, focused: null });
      expect(r?.panes[0]).toMatchObject({ kind: 'terminal', sessionId: expected });
    }
  });

  it('keeps a letters-only permissionMode, and only beside a session id', () => {
    const mode = (raw: Record<string, unknown>) =>
      parseSavedTab({ panes: [{ ...term('a'), ...raw }], layout: null, focused: null })?.panes[0];
    expect(mode({ sessionId: 's1', permissionMode: 'bypassPermissions' })).toMatchObject({
      permissionMode: 'bypassPermissions',
    });
    expect(mode({ sessionId: 's1', permissionMode: 'plan; rm -rf ~' })).not.toHaveProperty('permissionMode');
    expect(mode({ sessionId: 's1', permissionMode: 7 })).not.toHaveProperty('permissionMode');
    expect(mode({ sessionId: null, permissionMode: 'bypassPermissions' })).not.toHaveProperty('permissionMode');
  });

  it('filters scrollbackId to the same alphabet, dropping it when unsafe', () => {
    for (const [input, expected] of ids) {
      const pane = parseSavedTab({ panes: [{ ...term('a'), scrollbackId: input }], layout: null, focused: null })
        ?.panes[0];
      if (expected === null) expect(pane).not.toHaveProperty('scrollbackId');
      else expect(pane).toMatchObject({ scrollbackId: expected });
    }
  });

  it('keeps a well-formed pty and drops any other', () => {
    const pty = (v: unknown) => parseSavedTab({ panes: [{ ...term('a'), pty: v }], layout: null, focused: null })?.panes[0];
    expect(pty({ id: 4, startedAt: 1794441811754 })).toMatchObject({ pty: { id: 4, startedAt: 1794441811754 } });
    for (const bad of [null, 4, { id: 4 }, { id: '4', startedAt: 1 }, { id: 1.5, startedAt: 1 }]) {
      expect(pty(bad)).not.toHaveProperty('pty');
    }
  });

  it('filters scratchId to the same alphabet, keeping the pad', () => {
    for (const [input, expected] of ids) {
      const r = parseSavedTab({ panes: [{ ...scratch('a'), scratchId: input }], layout: null, focused: null });
      expect(r?.panes[0]).toEqual({ ...scratch('a', true), scratchId: expected });
    }
  });
});

describe('database panes', () => {
  const db = (extra: Record<string, unknown> = {}) => ({
    key: 'd',
    kind: 'database' as const,
    collapsed: true,
    connectionId: 'c0ffee-12',
    queryId: 'f1e2-d3c4',
    ...extra,
  });
  const parse = (pane: unknown) => parseSavedTab({ panes: [pane], layout: null, focused: null })?.panes[0];

  it('round-trips the connection, query, and divider', () => {
    expect(parse(db({ divider: 0.6 }))).toEqual(db({ divider: 0.6 }));
    expect(parse(db())).toEqual(db());
  });

  it('drops a bad connection or query id to null, keeping the pane', () => {
    for (const bad of ['a b', '../x', 7, '', 'x'.repeat(65), null]) {
      expect(parse(db({ connectionId: bad }))).toEqual(db({ connectionId: null }));
      expect(parse(db({ queryId: bad }))).toEqual(db({ queryId: null }));
    }
  });

  it('drops a divider that is not a finite number', () => {
    for (const bad of ['0.5', NaN, Infinity, null]) expect(parse(db({ divider: bad }))).toEqual(db());
  });

  it('round-trips the database and whether the tree is collapsed', () => {
    expect(parse(db({ database: 'sales', treeCollapsed: true }))).toEqual(db({ database: 'sales', treeCollapsed: true }));
    expect(parse(db({ treeCollapsed: false }))).toEqual(db({ treeCollapsed: false }));
    expect(parse(db({ treeWidth: 300 }))).toEqual(db({ treeWidth: 300 }));
  });

  it('drops a database or tree flag of the wrong type', () => {
    for (const bad of [7, '', null, true, 'x'.repeat(257)]) expect(parse(db({ database: bad }))).toEqual(db());
    for (const bad of ['yes', 1, null]) expect(parse(db({ treeCollapsed: bad }))).toEqual(db());
    for (const bad of ['300', NaN, Infinity, null]) expect(parse(db({ treeWidth: bad }))).toEqual(db());
  });
});

describe('resumeCommand', () => {
  it('adds the permission mode unless it is absent, default, or unsafe', () => {
    expect(resumeCommand('s1', 'bypassPermissions')).toBe('claude --resume s1 --permission-mode bypassPermissions');
    expect(resumeCommand('s1', 'acceptEdits')).toBe('claude --resume s1 --permission-mode acceptEdits');
    expect(resumeCommand('s1', 'default')).toBe('claude --resume s1');
    expect(resumeCommand('s1', undefined)).toBe('claude --resume s1');
    expect(resumeCommand('s1', 'x && y')).toBe('claude --resume s1');
  });

  it('builds the command for each agent', () => {
    expect(resumeCommand('s1', 'acceptEdits', 'claude')).toBe('claude --resume s1 --permission-mode acceptEdits');
    expect(resumeCommand('s1', 'acceptEdits', 'codex')).toBe('codex resume s1');
    expect(resumeCommand('s1', undefined, 'copilot')).toBe('copilot --resume s1');
    expect(resumeCommand('s1', undefined, 'copilot', 'gpt-5.1:high/x_y')).toBe(
      'copilot --resume s1 --model gpt-5.1:high/x_y',
    );
  });

  it('drops an unsafe Copilot model', () => {
    expect(resumeCommand('s1', undefined, 'copilot', 'x; rm -rf /')).toBe('copilot --resume s1');
    expect(resumeCommand('s1', undefined, 'copilot', 'a'.repeat(101))).toBe('copilot --resume s1');
  });
});

describe('terminal pane agent', () => {
  const parse = (extra: object) =>
    parseSavedTab({ panes: [{ key: 'a', kind: 'terminal', cwd: '/c', collapsed: false, sessionId: 's1', ...extra }] })
      ?.panes[0] as { agent?: string; resumeModel?: string };

  it('reads a missing or unknown agent as Claude and keeps the others', () => {
    expect(parse({}).agent).toBeUndefined();
    expect(parse({ agent: 'gemini' }).agent).toBeUndefined();
    expect(parse({ agent: 'codex' }).agent).toBe('codex');
    expect(parse({ agent: 'copilot', resumeModel: 'gpt-5' })).toMatchObject({ agent: 'copilot', resumeModel: 'gpt-5' });
  });

  it('rejects an unsafe resume model', () => {
    expect(parse({ agent: 'copilot', resumeModel: 'a b' }).resumeModel).toBeUndefined();
    expect(parse({ agent: 'copilot', resumeModel: '$(x)' }).resumeModel).toBeUndefined();
  });
});

describe('remapLayout', () => {
  it('renames leaves and keeps the split structure', () => {
    const layout: Layout = {
      kind: 'split',
      dir: 'column',
      ratio: 0.4,
      a: pane('a'),
      b: row(pane('b'), pane('c'), 0.7),
    };
    const map = new Map([
      ['a', 'p1'],
      ['b', 'p2'],
      ['c', 'p3'],
    ]);
    expect(remapLayout(layout, map)).toEqual({
      kind: 'split',
      dir: 'column',
      ratio: 0.4,
      a: pane('p1'),
      b: row(pane('p2'), pane('p3'), 0.7),
    });
  });

  it('leaves unmapped ids alone and does not mutate the input', () => {
    const layout = row(pane('a'), pane('b'));
    const out = remapLayout(layout, new Map([['a', 'x']]));
    expect(out).toEqual(row(pane('x'), pane('b')));
    expect(layout).toEqual(row(pane('a'), pane('b')));
  });
});

describe('terminal profile', () => {
  const make = (profile: unknown) => ({
    panes: [{ ...term('a'), profile }],
    layout: { kind: 'pane', paneId: 'a' },
    focused: 'a',
  });

  it('keeps a well-formed profile id', () => {
    expect(parseSavedTab(make('pwsh'))?.panes[0]).toMatchObject({ profile: 'pwsh' });
  });

  it('keeps a version 2 terminal profile', () => {
    const r = parseSavedTab({ terminals: [{ ...legacy('a'), profile: 'cmd' }], layout: pane('a'), focused: 'a' });
    expect(r?.panes[0]).toEqual({ ...term('a'), profile: 'cmd' });
  });

  it('drops malformed profile values', () => {
    for (const bad of ['', 'has space', 'x'.repeat(33), 3]) {
      expect(parseSavedTab(make(bad))?.panes[0]).not.toHaveProperty('profile');
    }
  });
});

describe('parseSavedWorkspace', () => {
  const tab = (name: string | null, ...keys: string[]) => ({
    name,
    panes: keys.map((k) => term(k)),
    layout: keys.length === 1 ? pane(keys[0]) : row(pane(keys[0]), pane(keys[1])),
    focused: keys[0],
  });
  const v2tab = (name: string | null, ...keys: string[]) => {
    const { panes: _, ...rest } = tab(name, ...keys);
    return { ...rest, terminals: keys.map((k) => legacy(k)) };
  };
  const v3 = (tabs: unknown[], activeTab: unknown = 0, collapsedSections: unknown = []) => ({
    version: 3,
    tabs,
    activeTab,
    collapsedSections,
  });

  it('round-trips a version 3 workspace with both kinds, names, the active tab, and collapsed sections', () => {
    const ws = {
      version: 3 as const,
      tabs: [
        {
          name: null,
          panes: [term('a', false, 'abc-1'), scratch('b', false, '0f9e-8d7c'), scratch('c', true)],
          layout: row(pane('a'), pane('b')),
          focused: 'b',
        },
        tab('Logs', 'd'),
      ],
      activeTab: 1,
      collapsedSections: ['panes' as const, 'external' as const],
    };
    expect(parseSavedWorkspace(ws)).toEqual(ws);
  });

  it('round-trips a version 3 workspace mixing terminal, scratch, and Files panes', () => {
    const ws = {
      version: 3 as const,
      tabs: [
        {
          name: null,
          panes: [term('a'), scratch('b'), files('c', false, '/c/c/x.txt')],
          layout: row(pane('a'), row(pane('b'), pane('c'))),
          focused: 'c',
        },
      ],
      activeTab: 0,
      collapsedSections: [],
    };
    expect(parseSavedWorkspace(ws)).toEqual(ws);
  });

  it('loads a version 2 workspace as terminal panes with no collapsed sections', () => {
    const r = parseSavedWorkspace({
      version: 2,
      tabs: [v2tab(null, 'a', 'b'), v2tab('Logs', 'c')],
      activeTab: 1,
      collapsedSections: ['panes'],
    });
    expect(r).toEqual({
      version: 3,
      tabs: [tab(null, 'a', 'b'), tab('Logs', 'c')],
      activeTab: 1,
      collapsedSections: [],
    });
  });

  it('keeps a positive dashboard width and drops anything else', () => {
    expect(parseSavedWorkspace({ ...v3([]), dashboardWidth: 420 })?.dashboardWidth).toBe(420);
    expect(parseSavedWorkspace({ ...v3([]), filesHiddenColumns: ['size'] })?.filesHiddenColumns).toEqual(['size']);
    expect(parseSavedWorkspace({ ...v3([]), filesHiddenColumns: 'size' })?.filesHiddenColumns).toBeUndefined();
    for (const bad of [0, -5, 'wide', Number.NaN, null]) {
      expect(parseSavedWorkspace({ ...v3([]), dashboardWidth: bad })).not.toHaveProperty('dashboardWidth');
    }
  });

  it('keeps text zoom, falling back per field to 1', () => {
    const raw = { ...v3([]), textZoom: { filesList: 1.25, filePreview: 4, gitDiff: 'big' } };
    expect(parseSavedWorkspace(raw)?.textZoom).toEqual({
      filesList: 1.25,
      filePreview: 1,
      gitDiff: 1,
      searchPreview: 1,
      scratch: 1,
      containerLogs: 1,
      databaseResults: 1,
    });
    expect(parseSavedWorkspace({ ...v3([]), textZoom: 2 })).not.toHaveProperty('textZoom');
  });

  it('keeps text wrap, reading anything but true as off', () => {
    const raw = { ...v3([]), textWrap: { filePreview: true, gitDiff: 'yes' } };
    expect(parseSavedWorkspace(raw)?.textWrap).toEqual({ filePreview: true, gitDiff: false, searchPreview: false });
    expect(parseSavedWorkspace({ ...v3([]), textWrap: true })).not.toHaveProperty('textWrap');
  });

  it('accepts the empty workspace', () => {
    expect(parseSavedWorkspace(EMPTY_WORKSPACE)).toEqual(EMPTY_WORKSPACE);
  });

  it('rejects unknown versions and wrong shapes', () => {
    expect(parseSavedWorkspace(null)).toBeNull();
    expect(parseSavedWorkspace('x')).toBeNull();
    expect(parseSavedWorkspace([])).toBeNull();
    expect(parseSavedWorkspace({ version: 4, tabs: [], activeTab: 0 })).toBeNull();
    expect(parseSavedWorkspace({ version: '3', tabs: [], activeTab: 0 })).toBeNull();
    expect(parseSavedWorkspace({ version: 3, tabs: 'no', activeTab: 0 })).toBeNull();
    expect(parseSavedWorkspace({ version: 2, tabs: 'no', activeTab: 0 })).toBeNull();
    expect(parseSavedWorkspace({ version: 1, terminals: 'no' })).toBeNull();
  });

  it('filters collapsed sections and defaults them when absent', () => {
    expect(parseSavedWorkspace(v3([tab(null, 'a')], 0, ['pins', 'bogus', 'folder', 7]))?.collapsedSections).toEqual([
      'pins',
    ]);
    expect(parseSavedWorkspace(v3([tab(null, 'a')], 0, 'panes'))?.collapsedSections).toEqual([]);
    expect(parseSavedWorkspace({ version: 3, tabs: [], activeTab: 0 })?.collapsedSections).toEqual([]);
  });

  it('keeps a boolean Panes path toggle and drops anything else', () => {
    expect(parseSavedWorkspace({ ...v3([]), showPanePaths: true })?.showPanePaths).toBe(true);
    expect(parseSavedWorkspace({ ...v3([]), showPanePaths: false })?.showPanePaths).toBe(false);
    expect(parseSavedWorkspace({ ...v3([]), showPanePaths: 'yes' })?.showPanePaths).toBeUndefined();
    expect(parseSavedWorkspace(v3([]))?.showPanePaths).toBeUndefined();
    expect(parseSavedWorkspace({ ...v3([]), hideStoppedContainers: true })?.hideStoppedContainers).toBe(true);
    expect(parseSavedWorkspace({ ...v3([]), hideStoppedContainers: 'yes' })?.hideStoppedContainers).toBeUndefined();
    expect(parseSavedWorkspace(v3([]))?.hideStoppedContainers).toBeUndefined();
  });

  it('round-trips the Needs you hides and drops non-strings', () => {
    const keys = ['pull|a/b#1|review|2026-01-01', 'usage|claude|5-hour|1999'];
    const saved = parseSavedWorkspace(JSON.parse(JSON.stringify({ ...v3([]), needsYouHides: keys })));
    expect(saved?.needsYouHides).toEqual(keys);
    expect(parseSavedWorkspace({ ...v3([]), needsYouHides: ['a', 7, null] })?.needsYouHides).toEqual(['a']);
    expect(parseSavedWorkspace({ ...v3([]), needsYouHides: [] })?.needsYouHides).toBeUndefined();
    expect(parseSavedWorkspace({ ...v3([]), needsYouHides: 'a' })?.needsYouHides).toBeUndefined();
    expect(parseSavedWorkspace(v3([]))?.needsYouHides).toBeUndefined();
  });

  it('keeps only a true hideGlobalPins flag', () => {
    expect(parseSavedWorkspace({ ...v3([]), hideGlobalPins: true })?.hideGlobalPins).toBe(true);
    expect(parseSavedWorkspace({ ...v3([]), hideGlobalPins: false })?.hideGlobalPins).toBeUndefined();
    expect(parseSavedWorkspace(v3([]))?.hideGlobalPins).toBeUndefined();
  });

  it('keeps only a true Panes AI filter flag', () => {
    expect(parseSavedWorkspace({ ...v3([]), agentPanesOnly: true })?.agentPanesOnly).toBe(true);
    expect(parseSavedWorkspace({ ...v3([]), agentPanesOnly: 'yes' })?.agentPanesOnly).toBeUndefined();
    expect(parseSavedWorkspace(v3([]))?.agentPanesOnly).toBeUndefined();
  });

  it('keeps only a true dashboard hide-notice flag', () => {
    expect(parseSavedWorkspace({ ...v3([]), dashboardHideNoticeShown: true })?.dashboardHideNoticeShown).toBe(true);
    expect(parseSavedWorkspace({ ...v3([]), dashboardHideNoticeShown: false })).not.toHaveProperty('dashboardHideNoticeShown');
    expect(parseSavedWorkspace({ ...v3([]), dashboardHideNoticeShown: 1 })).not.toHaveProperty('dashboardHideNoticeShown');
  });

  it('keeps only a true tour-done flag', () => {
    expect(parseSavedWorkspace({ ...v3([]), tourDone: true })?.tourDone).toBe(true);
    expect(parseSavedWorkspace({ ...v3([]), tourDone: false })).not.toHaveProperty('tourDone');
    expect(parseSavedWorkspace({ ...v3([]), tourDone: 'yes' })).not.toHaveProperty('tourDone');
  });

  it('keeps only a true AppImage offer flag', () => {
    expect(parseSavedWorkspace({ ...v3([]), appImageOfferShown: true })?.appImageOfferShown).toBe(true);
    expect(parseSavedWorkspace({ ...v3([]), appImageOfferShown: false })).not.toHaveProperty('appImageOfferShown');
    expect(parseSavedWorkspace({ ...v3([]), appImageOfferShown: 'yes' })).not.toHaveProperty('appImageOfferShown');
    expect(parseSavedWorkspace({ ...v3([]), lastTip: 'zoom' })?.lastTip).toBe('zoom');
    expect(parseSavedWorkspace({ ...v3([]), lastTip: '' })).not.toHaveProperty('lastTip');
    expect(parseSavedWorkspace({ ...v3([]), lastTip: 3 })).not.toHaveProperty('lastTip');
  });

  it('keeps a saved element order and cleans it', () => {
    const order = ['clock', 'launch', 'needs', 'external', 'system', 'media', 'wave', 'favorites', 'layouts', 'panes', 'containers', 'ports', 'ship', 'branch', 'localModels'];
    expect(parseSavedWorkspace({ ...v3([]), dashboardSectionOrder: order })?.dashboardSectionOrder).toEqual(order);
    const messy = ['panes', 'bogus', 'panes', 7, 'favorites', 'layouts', 'containers', 'external', 'clock', 'folder', 'launch'];
    expect(parseSavedWorkspace({ ...v3([]), dashboardSectionOrder: messy })?.dashboardSectionOrder).toEqual([
      'panes',
      'favorites',
      'layouts',
      'containers',
      'ports',
      'ship',
      'branch',
      'localModels',
      'external',
      'system',
      'media',
      'wave',
      'clock',
      'launch',
      'needs',
    ]);
  });

  it('inserts a missing element at its default position', () => {
    const raw = { ...v3([]), dashboardSectionOrder: ['clock', 'favorites', 'layouts', 'containers', 'external'] };
    expect(parseSavedWorkspace(raw)?.dashboardSectionOrder).toEqual([
      'clock',
      'launch',
      'needs',
      'favorites',
      'layouts',
      'panes',
      'containers',
      'ports',
      'ship',
      'branch',
      'localModels',
      'external',
      'system',
      'media',
      'wave',
    ]);
  });

  it('leaves the element order absent when the file has no field, and defaults a non-array', () => {
    expect(parseSavedWorkspace(v3([]))).not.toHaveProperty('dashboardSectionOrder');
    expect(parseSavedWorkspace({ ...v3([]), dashboardSectionOrder: 'panes' })?.dashboardSectionOrder).toEqual([
      'clock',
      'launch',
      'needs',
      'favorites',
      'layouts',
      'panes',
      'containers',
      'ports',
      'ship',
      'branch',
      'localModels',
      'external',
      'system',
      'media',
      'wave',
    ]);
  });

  it('keeps the top slot elements, reading an older clock flag', () => {
    const top = (raw: Record<string, unknown>) => parseSavedWorkspace({ ...v3([]), ...raw })?.dashboardTopElements;
    expect(top({ dashboardTopElements: ['panes', 'nope', 'clock', 'launch'] })).toEqual(['panes', 'clock', 'launch']);
    expect(top({ dashboardTopElements: ['clock', 'launch'] })).toEqual(['clock', 'launch']);
    expect(top({ dashboardTopElements: [], dashboardSectionOrder: ['launch'] })).toEqual([]);
    expect(top({ dashboardTopElements: [], dashboardClockTop: true, dashboardSectionOrder: ['launch'] })).toEqual([]);
    expect(parseSavedWorkspace({ ...v3([]), dashboardClockTop: 'yes' })).not.toHaveProperty('dashboardTopElements');
    expect(parseSavedWorkspace(v3([]))).not.toHaveProperty('dashboardTopElements');
  });

  it('keeps the right column elements and the Pins column', () => {
    const saved = (raw: Record<string, unknown>) => parseSavedWorkspace({ ...v3([]), ...raw });
    expect(saved({ dashboardRightElements: ['clock', 'nope', 'wave'] })?.dashboardRightElements).toEqual(['clock', 'wave']);
    expect(saved({ dashboardRightElements: [] })?.dashboardRightElements).toEqual([]);
    expect(saved({})).not.toHaveProperty('dashboardRightElements');
    expect(saved({ dashboardPinsColumn: 'right' })?.dashboardPinsColumn).toBe('right');
    expect(saved({ dashboardPinsColumn: 'up' })).not.toHaveProperty('dashboardPinsColumn');
  });

  it('puts Launch last in the top slot of a file saved before it was an element', () => {
    const saved = (raw: Record<string, unknown>) => parseSavedWorkspace({ ...v3([]), ...raw });
    expect(saved({ dashboardClockTop: false })?.dashboardTopElements).toEqual(['launch']);
    expect(saved({ dashboardClockTop: true })?.dashboardTopElements).toEqual(['clock', 'launch']);
    const custom = saved({
      dashboardSectionOrder: ['favorites', 'clock', 'panes', 'layouts', 'containers', 'external', 'system'],
      dashboardTopElements: ['favorites', 'clock'],
    });
    expect(custom?.dashboardTopElements).toEqual(['favorites', 'clock', 'launch']);
    expect(custom?.dashboardSectionOrder?.slice(0, 4)).toEqual(['favorites', 'clock', 'launch', 'needs']);
    // Once Launch is placed anywhere, the file's placement stands.
    const moved = saved({
      dashboardSectionOrder: ['clock', 'panes', 'launch', 'favorites', 'layouts', 'containers', 'external', 'system'],
      dashboardTopElements: ['clock'],
    });
    expect(moved?.dashboardTopElements).toEqual(['clock']);
  });

  it('loads a version 1 file as one unnamed tab', () => {
    const v1 = { version: 1, terminals: [legacy('a'), legacy('b', true)], layout: pane('a'), focused: 'a' };
    expect(parseSavedWorkspace(v1)).toEqual({
      version: 3,
      tabs: [{ name: null, panes: [term('a'), term('b', true)], layout: pane('a'), focused: 'a' }],
      activeTab: 0,
      collapsedSections: [],
    });
  });

  it('loads an empty version 1 file as no tabs', () => {
    expect(parseSavedWorkspace({ version: 1, terminals: [], layout: null, focused: null })).toEqual(EMPTY_WORKSPACE);
  });

  it('keeps keys unique across tabs and kinds, dropping later duplicates and their leaves', () => {
    const second = { name: null, panes: [scratch('b'), term('c')], layout: row(pane('b'), pane('c')), focused: 'b' };
    const r = parseSavedWorkspace(v3([tab(null, 'a', 'b'), second]));
    expect(r?.tabs[1]).toEqual({ name: null, panes: [term('c')], layout: pane('c'), focused: 'c' });
  });

  it('keeps a tab of only scratch pads', () => {
    const pads = { name: null, panes: [scratch('a')], layout: pane('a'), focused: 'a' };
    expect(parseSavedWorkspace(v3([pads]))?.tabs).toEqual([pads]);
  });

  it('drops malformed and emptied tabs, keeping the active tab where it can', () => {
    const r = parseSavedWorkspace(
      v3([7, tab(null, 'a'), { name: 'x', panes: [] }, { name: 'y', panes: [{ key: 'z', kind: 'nope', collapsed: false }] }, tab('Keep', 'b')], 4),
    );
    expect(r?.tabs.map((t) => t.panes[0].key)).toEqual(['a', 'b']);
    expect(r?.activeTab).toBe(1);
  });

  it('clamps or defaults a bad activeTab', () => {
    const tabs = [tab(null, 'a'), tab(null, 'b')];
    expect(parseSavedWorkspace(v3(tabs, 9))?.activeTab).toBe(1);
    expect(parseSavedWorkspace(v3(tabs, -2))?.activeTab).toBe(0);
    expect(parseSavedWorkspace(v3(tabs, 0.5))?.activeTab).toBe(0);
    expect(parseSavedWorkspace(v3(tabs, '1'))?.activeTab).toBe(0);
    expect(parseSavedWorkspace({ version: 3, tabs })?.activeTab).toBe(0);
  });

  it('falls back to the previous tab when the active one is dropped', () => {
    const r = parseSavedWorkspace(v3([tab(null, 'a'), { name: null, panes: [] }, tab(null, 'b')], 1));
    expect(r?.activeTab).toBe(0);
  });
});

describe('pruneLayout', () => {
  it('keeps a layout whose keys are all known and drops leaves with unknown keys', () => {
    expect(pruneLayout(row(pane('a'), pane('b')), new Set(['a', 'b']))).toEqual(row(pane('a'), pane('b')));
    expect(pruneLayout(row(pane('a'), pane('b')), new Set(['a']))).toEqual(pane('a'));
  });
});
