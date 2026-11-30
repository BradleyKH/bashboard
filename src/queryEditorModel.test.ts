import { describe, expect, it } from 'vitest';
import { errorSpan, queryKey, runTarget, wholeTarget } from './queryEditorModel';

const key = (k: string, mods: Partial<Record<'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey', boolean>> = {}) => ({
  key: k,
  ctrlKey: false,
  metaKey: false,
  shiftKey: false,
  altKey: false,
  ...mods,
});

describe('queryKey', () => {
  it('maps Ctrl+Enter and F5 to run, Ctrl+Shift+Enter to run all, Esc to cancel', () => {
    expect(queryKey(key('Enter', { ctrlKey: true }), 'windows')).toBe('run');
    expect(queryKey(key('F5'), 'windows')).toBe('run');
    expect(queryKey(key('Enter', { ctrlKey: true, shiftKey: true }), 'linux')).toBe('runAll');
    expect(queryKey(key('Escape'), 'windows')).toBe('cancel');
  });

  it('uses Cmd on macOS and ignores Ctrl there', () => {
    expect(queryKey(key('Enter', { metaKey: true }), 'macos')).toBe('run');
    expect(queryKey(key('Enter', { ctrlKey: true }), 'macos')).toBeNull();
    expect(queryKey(key('Enter', { metaKey: true }), 'windows')).toBeNull();
  });

  it('leaves plain Enter, Alt chords, and modified F5 or Esc alone', () => {
    expect(queryKey(key('Enter'), 'windows')).toBeNull();
    expect(queryKey(key('Enter', { ctrlKey: true, altKey: true }), 'windows')).toBeNull();
    expect(queryKey(key('F5', { ctrlKey: true }), 'windows')).toBeNull();
    expect(queryKey(key('Escape', { shiftKey: true }), 'windows')).toBeNull();
  });
});

describe('runTarget', () => {
  const sql = 'select 1;\nselect 2;';
  it('runs the selection as it stands', () => {
    expect(runTarget(sql, 7, 9)).toEqual({ sql: '1;', start: 7 });
    expect(runTarget(sql, 9, 7)).toEqual({ sql: '1;', start: 7 });
  });
  it('runs the statement at the cursor when nothing is selected', () => {
    expect(runTarget(sql, 14, 14)).toEqual({ sql: 'select 2', start: 10 });
  });
  it('takes the dialect for the statement at the cursor', () => {
    const pg = 'do $$ begin select 1; end $$; select 2;';
    expect(runTarget(pg, 5, 5, 'postgres')).toEqual({ sql: 'do $$ begin select 1; end $$', start: 0 });
    const ms = 'select 1\nselect 2\nGO\nselect 3';
    expect(runTarget(ms, 3, 3, 'sqlserver')).toEqual({ sql: 'select 1\nselect 2', start: 0 });
  });
  it('has nothing to run for a blank selection or text', () => {
    expect(runTarget('a  \n b', 1, 4)).toBeNull();
    expect(runTarget('  \n', 1, 1)).toBeNull();
  });
});

describe('wholeTarget', () => {
  it('returns the text from offset 0, or null when blank', () => {
    expect(wholeTarget('a; b')).toEqual({ sql: 'a; b', start: 0 });
    expect(wholeTarget(' \n')).toBeNull();
  });
});

describe('errorSpan', () => {
  it('covers the word at the offset', () => {
    expect(errorSpan('select frm t', 7)).toEqual([7, 10]);
    expect(errorSpan('select frm t', 9)).toEqual([9, 10]);
  });
  it('covers one character off a word', () => {
    expect(errorSpan('select (', 7)).toEqual([7, 8]);
  });
  it('clamps to the last character and handles empty text', () => {
    expect(errorSpan('select', 50)).toEqual([5, 6]);
    expect(errorSpan('select ', 7)).toEqual([6, 7]);
    expect(errorSpan('', 0)).toBeNull();
    expect(errorSpan('abc', -4)).toEqual([0, 3]);
  });
  it('does not split a surrogate pair', () => {
    expect(errorSpan('a \u{1F600} b', 2)).toEqual([2, 4]);
    expect(errorSpan('a \u{1F600} b', 3)).toEqual([2, 4]);
  });
});
