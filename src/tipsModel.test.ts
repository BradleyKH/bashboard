import { describe, expect, it } from 'vitest';
import { ACTION_NAMES, DEFAULT_KEYBINDINGS, MAC_DEFAULT_KEYBINDINGS, type KeybindingEntry } from './keymap';
import { availableTips, nextTipIndex, tipActions, tipParts, TIPS, type Tip } from './tipsModel';

describe('TIPS', () => {
  it('names only real actions', () => {
    for (const t of TIPS) for (const a of tipActions(t)) expect(ACTION_NAMES, t.id).toContain(a.action);
  });

  it('has unique ids', () => {
    expect(new Set(TIPS.map((t) => t.id)).size).toBe(TIPS.length);
  });

  it('shows every tip with the default keys on Windows', () => {
    expect(availableTips(DEFAULT_KEYBINDINGS, 'windows').map((t) => t.id)).toEqual(TIPS.map((t) => t.id));
  });

  it('shows the tips whose keys macOS binds by default, without the Local Browser or Media', () => {
    const ids = availableTips(MAC_DEFAULT_KEYBINDINGS, 'macos').map((t) => t.id);
    expect(ids).not.toContain('localhost-links');
    expect(ids).not.toContain('local-browser');
    expect(ids).not.toContain('media-menu');
    // splitAuto and the rest are bound on macOS too, so only the features drop tips.
    expect(ids.length).toBe(TIPS.length - 3);
  });
});

describe('availableTips', () => {
  it('leaves out a tip whose action has no key', () => {
    const entries: KeybindingEntry[] = DEFAULT_KEYBINDINGS.filter((e) => e.action !== 'nextAttention');
    expect(availableTips(entries, 'windows').map((t) => t.id)).not.toContain('next-attention');
  });

  it('checks a direction', () => {
    const entries = DEFAULT_KEYBINDINGS.filter((e) => !(e.action === 'resizePane' && e.direction === 'left'));
    expect(availableTips(entries, 'windows').map((t) => t.id)).not.toContain('resize-pane');
  });
});

describe('nextTipIndex', () => {
  const ids = (list: string[]): Tip[] => list.map((id) => TIPS.find((t) => t.id === id) as Tip);

  it('starts at the first tip with none shown', () => {
    expect(nextTipIndex(TIPS, null)).toBe(0);
    expect(nextTipIndex(TIPS, 'no-such-tip')).toBe(0);
  });

  it('moves on to the tip after the last one, wrapping', () => {
    expect(nextTipIndex(TIPS, TIPS[0].id)).toBe(1);
    expect(nextTipIndex(TIPS, TIPS[TIPS.length - 1].id)).toBe(0);
  });

  it('places the next tip when the last one is not available here', () => {
    const tips = ids([TIPS[0].id, TIPS[3].id, TIPS[5].id]);
    expect(nextTipIndex(tips, TIPS[1].id)).toBe(1);
    expect(nextTipIndex(tips, TIPS[TIPS.length - 1].id)).toBe(0);
  });
});

describe('tipParts', () => {
  const tip = (text: string): Tip => ({ id: 'x', text });

  it('resolves keys and names Mod for the OS', () => {
    const entries = [{ keys: 'ctrl+shift+p', action: 'openPalette' }];
    expect(tipParts(tip('{openPalette} or Mod+click'), entries, 'windows')).toEqual([
      { keys: ['Ctrl+Shift+P'] },
      { text: ' or Ctrl+click' },
    ]);
    expect(tipParts(tip('Mod+Enter'), [], 'macos')).toEqual([{ text: 'Cmd+Enter' }]);
  });
});
