import { describe, expect, it } from 'vitest';
import { normalizePaneName, PANE_NAME_MAX, paneTitle, renamedPaneName } from './paneNameModel';

describe('normalizePaneName', () => {
  it('trims and collapses whitespace, newlines included', () => {
    expect(normalizePaneName('  api   server \n logs ')).toBe('api server logs');
  });

  it('reads empty, blank, and non-string values as no name', () => {
    expect(normalizePaneName('')).toBeNull();
    expect(normalizePaneName('   \t\n')).toBeNull();
    expect(normalizePaneName(null)).toBeNull();
    expect(normalizePaneName(42)).toBeNull();
  });

  it(`caps the name at ${PANE_NAME_MAX} characters`, () => {
    expect(normalizePaneName('x'.repeat(200))).toBe('x'.repeat(PANE_NAME_MAX));
    expect(normalizePaneName('x'.repeat(PANE_NAME_MAX))).toBe('x'.repeat(PANE_NAME_MAX));
  });

  it('counts by code point and drops a trailing space the cap exposes', () => {
    const emoji = '\u{1F600}';
    expect(normalizePaneName(emoji.repeat(100))).toBe(emoji.repeat(PANE_NAME_MAX));
    expect(normalizePaneName(`${'a'.repeat(PANE_NAME_MAX - 1)} tail`)).toBe('a'.repeat(PANE_NAME_MAX - 1));
  });
});

describe('paneTitle', () => {
  it('prefers the name over the automatic title', () => {
    expect(paneTitle('build', 'repo')).toBe('build');
    expect(paneTitle(null, 'repo')).toBe('repo');
    expect(paneTitle(undefined, 'repo')).toBe('repo');
    expect(paneTitle('', 'repo')).toBe('repo');
  });
});

describe('renamedPaneName', () => {
  it('sets a new name', () => {
    expect(renamedPaneName('  build  ', null, 'repo')).toBe('build');
    expect(renamedPaneName('deploy', 'build', 'repo')).toBe('deploy');
  });

  it('clears the name on an empty value', () => {
    expect(renamedPaneName('', 'build', 'repo')).toBeNull();
    expect(renamedPaneName('   ', 'build', 'repo')).toBeNull();
  });

  it('changes nothing when the value matches the current name', () => {
    expect(renamedPaneName(' build ', 'build', 'repo')).toBeUndefined();
    expect(renamedPaneName('', null, 'repo')).toBeUndefined();
  });

  it('leaves an unnamed pane unnamed when its automatic title is saved untouched', () => {
    expect(renamedPaneName('repo', null, 'repo')).toBeUndefined();
  });

  it('names a pane after its automatic title when it already had another name', () => {
    expect(renamedPaneName('repo', 'build', 'repo')).toBe('repo');
  });
});
