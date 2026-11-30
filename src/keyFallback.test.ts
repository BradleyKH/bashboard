import { describe, expect, it } from 'vitest';
import { fallbackRuns } from './keyFallback';

describe('fallbackRuns', () => {
  it('runs a workspace action nobody offered yet', () => {
    expect(fallbackRuns({ type: 'newTab' }, false, true)).toBe(true);
    expect(fallbackRuns({ type: 'newTab' }, false, false)).toBe(true);
  });

  it('skips a key with no action', () => {
    expect(fallbackRuns(null, false, true)).toBe(false);
  });

  it('skips an action already offered to the dispatcher', () => {
    expect(fallbackRuns({ type: 'newTab' }, true, true)).toBe(false);
  });

  it('leaves text actions to the focused element inside a pane', () => {
    expect(fallbackRuns({ type: 'copy' }, false, true)).toBe(false);
    expect(fallbackRuns({ type: 'paste' }, false, true)).toBe(false);
    expect(fallbackRuns({ type: 'find' }, false, true)).toBe(false);
  });

  it('runs text actions outside the panes', () => {
    expect(fallbackRuns({ type: 'find' }, false, false)).toBe(true);
  });
});
