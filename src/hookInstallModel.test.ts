import { describe, expect, it } from 'vitest';
import type { HookScriptState } from './hookInstall';
import { entryChanges, entryDiff, hookAction, hookActionVerb, scriptLineLabel } from './hookInstallModel';

describe('hookAction', () => {
  const stop = { Stop: [{}] };

  it('is an update when nothing is added and the hook program is outdated', () => {
    expect(hookAction({ additions: {}, updates: {}, scriptState: 'outdated' })).toBe('update');
    expect(hookAction({ additions: stop, updates: {}, scriptState: 'outdated' })).toBe('install');
    expect(hookAction({ additions: {}, updates: {}, scriptState: 'missing' })).toBe('install');
    expect(hookAction({ additions: stop, updates: {}, scriptState: 'newer' })).toBe('install');
  });

  it('is an update when nothing is added and existing entries are out of date', () => {
    expect(hookAction({ additions: {}, updates: stop, scriptState: 'current' })).toBe('update');
    expect(hookAction({ additions: {}, updates: stop, scriptState: 'outdated' })).toBe('update');
    expect(hookAction({ additions: {}, updates: stop, scriptState: 'missing' })).toBe('update');
    expect(hookAction({ additions: { Notification: [{}] }, updates: stop, scriptState: 'current' })).toBe('install');
  });

  it('names the verb', () => {
    expect(hookActionVerb('update')).toBe('Update');
    expect(hookActionVerb('install')).toBe('Install');
  });
});

describe('scriptLineLabel', () => {
  const label = (scriptState: HookScriptState, installedVersion?: number | null, bundledVersion?: number) =>
    scriptLineLabel({ scriptState, installedVersion, bundledVersion });

  it('describes the write, or nothing when the hook program is left alone', () => {
    expect(label('missing')).toBe('Writes the hook program to');
    expect(label('outdated')).toBe('Updates the hook program at');
    expect(label('current', 6, 6)).toBeNull();
    expect(label('newer', 7, 6)).toBeNull();
  });

  it('names the versions when known', () => {
    expect(label('missing', null, 6)).toBe('Writes the hook program (version 6) to');
    expect(label('outdated', 5, 6)).toBe('Updates the hook program from version 5 to 6 at');
    expect(label('outdated', null, 6)).toBe('Updates the hook program to version 6 at');
  });
});

describe('entryDiff', () => {
  it('shows a rewritten command as removed and added, keeping the rest', () => {
    const before = [{ type: 'command', command: 'old', timeout: 5 }];
    const after = [{ type: 'command', command: 'new', timeout: 5 }];
    const rows = entryDiff(before, after).filter((l) => l.kind !== 'same');
    expect(rows).toEqual([
      { kind: 'del', text: '    "command": "old",' },
      { kind: 'add', text: '    "command": "new",' },
    ]);
  });

  it('shows an entry with no previous value as all added', () => {
    expect(entryDiff(undefined, { a: 1 }).every((l) => l.kind === 'add')).toBe(true);
  });
});

describe('entryChanges', () => {
  it('merges keys that change the same way', () => {
    const old = [{ command: 'old' }];
    const changes = entryChanges(
      { Stop: [{ command: 'new' }], SessionEnd: [{ command: 'new' }], statusLine: { command: 'wrapped' } },
      { Stop: old, SessionEnd: old, statusLine: { command: 'mine' } },
    );
    expect(changes.map((c) => c.keys)).toEqual([['Stop', 'SessionEnd'], ['statusLine']]);
  });

  it('keeps a key with no previous value apart from one that had one', () => {
    const changes = entryChanges({ Stop: [1], SessionEnd: [1] }, { Stop: [0] });
    expect(changes.map((c) => c.keys)).toEqual([['Stop'], ['SessionEnd']]);
  });
});
