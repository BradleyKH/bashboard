import { describe, expect, it } from 'vitest';
import { diffLines, hunks } from './textDiffModel';

const kinds = (before: string, after: string) => diffLines(before, after).map((l) => `${l.kind}:${l.text}`);

describe('diffLines', () => {
  it('keeps equal text whole', () => {
    expect(kinds('a\nb\n', 'a\nb\n')).toEqual(['same:a', 'same:b']);
  });

  it('marks a changed line as removed then added', () => {
    expect(kinds('a\nb\nc\n', 'a\nB\nc\n')).toEqual(['same:a', 'del:b', 'add:B', 'same:c']);
  });

  it('finds insertions and deletions in the middle', () => {
    expect(kinds('a\nb\nc\nd', 'a\nc\nx\nd')).toEqual(['same:a', 'del:b', 'same:c', 'add:x', 'same:d']);
  });

  it('treats a missing file as empty', () => {
    expect(kinds('', 'a\nb\n')).toEqual(['add:a', 'add:b']);
  });

  it('ignores CRLF against LF and a missing final newline', () => {
    expect(kinds('a\r\nb\r\n', 'a\nb')).toEqual(['same:a', 'same:b']);
  });
});

describe('hunks', () => {
  it('folds unchanged runs beyond the context into gaps', () => {
    const before = Array.from({ length: 20 }, (_, i) => `l${i}`).join('\n');
    const after = before.replace('l10', 'L10');
    const rows = hunks(diffLines(before, after), 2);
    expect(rows[0]).toEqual({ kind: 'gap', lines: 8 });
    expect(rows.slice(1, 7).map((r) => r.kind)).toEqual(['same', 'same', 'del', 'add', 'same', 'same']);
    expect(rows[7]).toEqual({ kind: 'gap', lines: 7 });
    expect(rows).toHaveLength(8);
  });

  it('folds an unchanged file into one gap', () => {
    expect(hunks(diffLines('a\nb', 'a\nb'))).toEqual([{ kind: 'gap', lines: 2 }]);
  });
});
