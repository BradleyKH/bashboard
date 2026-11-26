import { describe, expect, it } from 'vitest';
import { createVisibilityWatch, isWindowVisible } from './windowVisibility';

describe('isWindowVisible', () => {
  it('is visible only when the document is visible and the window is not minimized', () => {
    expect(isWindowVisible(true, false)).toBe(true);
    expect(isWindowVisible(false, false)).toBe(false);
    expect(isWindowVisible(true, true)).toBe(false);
    expect(isWindowVisible(false, true)).toBe(false);
  });
});

describe('createVisibilityWatch', () => {
  it('binds once, replays the current value, and stops calling a released watcher', () => {
    let binds = 0;
    let push: (visible: boolean) => void = () => {};
    const watch = createVisibilityWatch((cb) => {
      binds++;
      push = cb;
      cb(true);
    });
    const a: boolean[] = [];
    const b: boolean[] = [];
    const stopA = watch((v) => a.push(v));
    push(false);
    watch((v) => b.push(v));
    stopA();
    push(true);
    expect(binds).toBe(1);
    expect(a).toEqual([true, false]);
    expect(b).toEqual([false, true]);
  });
});
