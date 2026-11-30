import { describe, expect, it } from 'vitest';
import { type Layout } from './layout';
import { PaneZoom, canZoom, cyclePane } from './zoom';

const pane = (paneId: string): Layout => ({ kind: 'pane', paneId });
const row = (a: Layout, b: Layout): Layout => ({ kind: 'split', dir: 'row', ratio: 0.5, a, b });

describe('canZoom', () => {
  it('needs a split containing the focused pane', () => {
    expect(canZoom(row(pane('a'), pane('b')), 'a')).toBe(true);
    expect(canZoom(row(pane('a'), pane('b')), 'x')).toBe(false);
  });

  it('is false for one pane or no tree', () => {
    expect(canZoom(pane('a'), 'a')).toBe(false);
    expect(canZoom(null, 'a')).toBe(false);
  });
});

describe('PaneZoom', () => {
  it('zooms the focused pane and toggling again restores', () => {
    const z = new PaneZoom();
    const tree = row(pane('a'), pane('b'));
    expect(z.toggle('t1', tree, 'a')).toBe(true);
    expect(z.zoomed('t1', tree, 'a')).toBe('a');
    expect(z.toggle('t1', tree, 'a')).toBe(true);
    expect(z.zoomed('t1', tree, 'a')).toBeNull();
  });

  it('is per tab', () => {
    const z = new PaneZoom();
    const t1 = row(pane('a'), pane('b'));
    const t2 = row(pane('c'), pane('d'));
    z.toggle('t1', t1, 'a');
    expect(z.zoomed('t2', t2, 'c')).toBeNull();
    z.toggle('t2', t2, 'c');
    z.toggle('t1', t1, 'a');
    expect(z.zoomed('t1', t1, 'a')).toBeNull();
    expect(z.zoomed('t2', t2, 'c')).toBe('c');
  });

  it('ends when the tree is a new object, even if equal', () => {
    const z = new PaneZoom();
    const tree = row(pane('a'), pane('b'));
    z.toggle('t1', tree, 'a');
    expect(z.zoomed('t1', row(pane('a'), pane('b')), 'a')).toBeNull();
    expect(z.zoomed('t1', tree, 'a')).toBeNull();
  });

  it('ends when focus moves', () => {
    const z = new PaneZoom();
    const tree = row(pane('a'), pane('b'));
    z.toggle('t1', tree, 'a');
    expect(z.zoomed('t1', tree, 'b')).toBeNull();
    expect(z.zoomed('t1', tree, 'a')).toBeNull();
  });

  it('cannot zoom a single pane or an empty tree', () => {
    const z = new PaneZoom();
    expect(z.toggle('t1', pane('a'), 'a')).toBe(false);
    expect(z.toggle('t1', null, 'a')).toBe(false);
    expect(z.zoomed('t1', pane('a'), 'a')).toBeNull();
  });

  it('end and forget drop the zoom', () => {
    const z = new PaneZoom();
    const tree = row(pane('a'), pane('b'));
    z.toggle('t1', tree, 'a');
    expect(z.end('t1')).toBe(true);
    expect(z.end('t1')).toBe(false);
    expect(z.zoomed('t1', tree, 'a')).toBeNull();
    z.toggle('t1', tree, 'a');
    z.forget('t1');
    expect(z.zoomed('t1', tree, 'a')).toBeNull();
  });
});

describe('PaneZoom.retarget', () => {
  it('moves the zoom to another leaf of the same tree', () => {
    const z = new PaneZoom();
    const tree = row(pane('a'), pane('b'));
    z.toggle('t1', tree, 'a');
    expect(z.retarget('t1', tree, 'b')).toBe(true);
    expect(z.zoomed('t1', tree, 'b')).toBe('b');
  });

  it('refuses a stale tree and leaves the entry alone', () => {
    const z = new PaneZoom();
    const tree = row(pane('a'), pane('b'));
    z.toggle('t1', tree, 'a');
    expect(z.retarget('t1', row(pane('a'), pane('b')), 'b')).toBe(false);
    expect(z.zoomed('t1', tree, 'a')).toBe('a');
  });

  it('refuses an id that is not a leaf', () => {
    const z = new PaneZoom();
    const tree = row(pane('a'), pane('b'));
    z.toggle('t1', tree, 'a');
    expect(z.retarget('t1', tree, 'x')).toBe(false);
    expect(z.zoomed('t1', tree, 'a')).toBe('a');
  });

  it('refuses an unzoomed tab', () => {
    const z = new PaneZoom();
    const tree = row(pane('a'), pane('b'));
    expect(z.retarget('t1', tree, 'b')).toBe(false);
    expect(z.retarget('t1', null, 'b')).toBe(false);
    expect(z.zoomed('t1', tree, 'b')).toBeNull();
  });
});

describe('cyclePane', () => {
  const tree = row(pane('a'), row(pane('b'), pane('c')));

  it('steps forward and back in reading order', () => {
    expect(cyclePane(tree, 'a', 1)).toBe('b');
    expect(cyclePane(tree, 'b', 1)).toBe('c');
    expect(cyclePane(tree, 'c', -1)).toBe('b');
    expect(cyclePane(tree, 'b', -1)).toBe('a');
  });

  it('wraps at both ends', () => {
    expect(cyclePane(tree, 'c', 1)).toBe('a');
    expect(cyclePane(tree, 'a', -1)).toBe('c');
  });

  it('starts at the first or last leaf when the focused id is not a leaf', () => {
    expect(cyclePane(tree, 'x', 1)).toBe('a');
    expect(cyclePane(tree, 'x', -1)).toBe('c');
  });

  it('is null for a single pane or no tree', () => {
    expect(cyclePane(pane('a'), 'a', 1)).toBeNull();
    expect(cyclePane(pane('a'), 'a', -1)).toBeNull();
    expect(cyclePane(null, 'a', 1)).toBeNull();
  });
});
