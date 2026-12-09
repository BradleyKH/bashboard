import { describe, expect, it, vi } from 'vitest';
import { item, type MenuEntry, type MenuItem, type MenuSubmenu } from './contextMenuModel';
import { bandColor, titleStripMenuItems } from './titleStrip';

function hooks() {
  return { onCollapse: vi.fn(), onClose: vi.fn(), onZoom: vi.fn() };
}
const zoom = (available: boolean, zoomed = false) => ({ available, zoomed, attention: false });
const labels = (entries: MenuEntry[]) => entries.filter((e) => e.kind !== 'separator').map((e) => (e as { label: string }).label);
const find = (entries: MenuEntry[], label: string) => entries.find((e) => e.kind !== 'separator' && e.label === label)!;

describe('titleStripMenuItems', () => {
  it('omits Zoom when unavailable', () => {
    const entries = titleStripMenuItems({ kindItems: [], zoom: zoom(false) }, hooks());
    expect(labels(entries)).toEqual(['Change kind', 'Collapse', 'Close pane']);
  });

  it('offers Zoom, or Restore while zoomed', () => {
    expect(labels(titleStripMenuItems({ kindItems: [], zoom: zoom(true) }, hooks()))).toEqual([
      'Change kind', 'Collapse', 'Zoom', 'Close pane',
    ]);
    expect(labels(titleStripMenuItems({ kindItems: [], zoom: zoom(true, true) }, hooks()))).toContain('Restore');
  });

  it('holds the kind items in the Change kind submenu', () => {
    const kindItems = [item('Terminal', () => {}), item('Files', () => {})];
    const entries = titleStripMenuItems({ kindItems, zoom: zoom(false) }, hooks());
    expect((find(entries, 'Change kind') as MenuSubmenu).items).toBe(kindItems);
  });

  it('offers New pin only with its hook, before Close pane', () => {
    const onNewPin = vi.fn();
    const entries = titleStripMenuItems({ kindItems: [], zoom: zoom(false) }, { ...hooks(), onNewPin });
    expect(labels(entries)).toEqual(['Change kind', 'Collapse', 'New pin', 'Close pane']);
    (find(entries, 'New pin') as { run(): void }).run();
    expect(onNewPin).toHaveBeenCalledOnce();
  });

  it('offers Rename only with its hook, after Change kind', () => {
    const onRename = vi.fn();
    const entries = titleStripMenuItems({ kindItems: [], zoom: zoom(false) }, { ...hooks(), onRename });
    expect(labels(entries)).toEqual(['Change kind', 'Rename', 'Collapse', 'Close pane']);
    (find(entries, 'Rename') as { run(): void }).run();
    expect(onRename).toHaveBeenCalledOnce();
  });

  it('offers Move to new tab only with its hook and while the tab has another pane', () => {
    const onMoveToNewTab = vi.fn();
    const h = { ...hooks(), onMoveToNewTab };
    expect(labels(titleStripMenuItems({ kindItems: [], zoom: zoom(false) }, h))).not.toContain('Move to new tab');
    expect(labels(titleStripMenuItems({ kindItems: [], zoom: zoom(false), canMoveToNewTab: true }, hooks()))).not.toContain(
      'Move to new tab',
    );
    const entries = titleStripMenuItems({ kindItems: [], zoom: zoom(true), canMoveToNewTab: true }, h);
    expect(labels(entries)).toEqual(['Change kind', 'Collapse', 'Zoom', 'Move to new tab', 'Close pane']);
    (find(entries, 'Move to new tab') as { run(): void }).run();
    expect(onMoveToNewTab).toHaveBeenCalledOnce();
  });

  it('offers the agent access toggle for terminals, checked while agents may use the pane', () => {
    const onToggleAgentAccess = vi.fn();
    const h = { ...hooks(), onToggleAgentAccess };
    const menu = (openedByCli: boolean, allowed: boolean) =>
      titleStripMenuItems({ kindItems: [], zoom: zoom(false), agentAccess: { openedByCli, allowed } }, h);
    expect(labels(menu(false, false))).toEqual(['Change kind', 'Collapse', 'Let agents read and type here', 'Close pane']);
    const off = find(menu(false, false), 'Let agents read and type here') as MenuItem;
    expect(off.checked).toBe(false);
    expect(off.enabled).toBe(true);
    off.run();
    expect(onToggleAgentAccess).toHaveBeenCalledOnce();
    expect((find(menu(false, true), 'Let agents read and type here') as MenuItem).checked).toBe(true);
    // A terminal a bb command opened stays open to agents.
    const cli = find(menu(true, false), 'Let agents read and type here') as MenuItem;
    expect(cli.checked).toBe(true);
    expect(cli.enabled).toBe(false);
  });

  it('leaves the agent access toggle out without its state or its hook', () => {
    const onToggleAgentAccess = vi.fn();
    expect(labels(titleStripMenuItems({ kindItems: [], zoom: zoom(false) }, { ...hooks(), onToggleAgentAccess }))).not.toContain(
      'Let agents read and type here',
    );
    const access = { openedByCli: false, allowed: true };
    expect(labels(titleStripMenuItems({ kindItems: [], zoom: zoom(false), agentAccess: access }, hooks()))).not.toContain(
      'Let agents read and type here',
    );
  });

  it('calls each hook', () => {
    const h = hooks();
    const entries = titleStripMenuItems({ kindItems: [], zoom: zoom(true) }, h);
    for (const label of ['Collapse', 'Zoom', 'Close pane']) (find(entries, label) as { run(): void }).run();
    expect(h.onCollapse).toHaveBeenCalledOnce();
    expect(h.onZoom).toHaveBeenCalledOnce();
    expect(h.onClose).toHaveBeenCalledOnce();
  });
});

describe('bandColor', () => {
  it('gives each tag its color, prod red, and none no band', () => {
    expect(bandColor('dev')).toBe('#6cc287');
    expect(bandColor('test')).toBe('#e0b050');
    expect(bandColor('prod')).toBe('#e5534b');
    expect(bandColor('none')).toBeNull();
  });

  it('prefers a #rgb or #rrggbb color over the tag, even with no tag', () => {
    expect(bandColor('prod', '#123')).toBe('#123');
    expect(bandColor('dev', '#A1b2C3')).toBe('#A1b2C3');
    expect(bandColor('none', '#abcdef')).toBe('#abcdef');
  });

  it('falls back to the tag for any other color string', () => {
    for (const bad of ['red', '#12', '#1234', '#abcdefg', 'rgb(1,2,3)', '#123;background:url(x)', '']) {
      expect(bandColor('prod', bad)).toBe('#e5534b');
      expect(bandColor('none', bad)).toBeNull();
    }
    expect(bandColor('test', null)).toBe('#e0b050');
  });
});
