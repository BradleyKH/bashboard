import { describe, expect, it } from 'vitest';
import type { Cell, ColumnInfo } from './databaseModel';
import {
  alignsRight,
  clampCell,
  columnAt,
  columnOffsets,
  compareCells,
  filterOrder,
  initialColumnWidth,
  nextSort,
  normalizeRange,
  rangeContains,
  sortOrder,
  viewerText,
  visibleColumns,
  visibleRows,
} from './resultGridModel';

const col = (name: string, typeName = 'TEXT', json = false): ColumnInfo => ({
  name,
  typeName,
  nullable: null,
  json,
});

describe('visibleRows', () => {
  it('covers the viewport plus overscan', () => {
    expect(visibleRows(0, 100, 20, 1000, 2)).toEqual({ start: 0, end: 7 });
    expect(visibleRows(410, 100, 20, 1000, 2)).toEqual({ start: 18, end: 28 });
  });

  it('clamps to the row count', () => {
    expect(visibleRows(19_990, 100, 20, 1000, 3)).toEqual({ start: 996, end: 1000 });
    expect(visibleRows(0, 100, 20, 3, 5)).toEqual({ start: 0, end: 3 });
  });

  it('is empty with no rows', () => {
    expect(visibleRows(0, 100, 20, 0, 5)).toEqual({ start: 0, end: 0 });
  });

  it('stays small for 100,000 rows at any offset', () => {
    const w = visibleRows(1_000_000, 600, 22, 100_000, 8);
    expect(w.end - w.start).toBeLessThan(50);
    expect(w.start).toBe(Math.floor(1_000_000 / 22) - 8);
  });
});

describe('column windows', () => {
  const offsets = columnOffsets([100, 50, 200, 80]);

  it('builds left edges and a total', () => {
    expect(offsets).toEqual([0, 100, 150, 350, 430]);
  });

  it('finds the column at an x', () => {
    expect(columnAt(offsets, 0)).toBe(0);
    expect(columnAt(offsets, 99)).toBe(0);
    expect(columnAt(offsets, 100)).toBe(1);
    expect(columnAt(offsets, 349)).toBe(2);
    expect(columnAt(offsets, 10_000)).toBe(3);
    expect(columnAt(offsets, -5)).toBe(0);
  });

  it('covers the viewport plus overscan', () => {
    expect(visibleColumns(offsets, 120, 100, 0)).toEqual({ start: 1, end: 3 });
    expect(visibleColumns(offsets, 120, 100, 1)).toEqual({ start: 0, end: 4 });
    expect(visibleColumns(offsets, 0, 1000, 2)).toEqual({ start: 0, end: 4 });
  });

  it('is empty with no columns', () => {
    expect(visibleColumns(columnOffsets([]), 0, 500, 2)).toEqual({ start: 0, end: 0 });
  });
});

describe('ranges', () => {
  it('normalizes either corner first', () => {
    expect(normalizeRange({ row0: 5, col0: 3, row1: 1, col1: 0 })).toEqual({
      row0: 1,
      col0: 0,
      row1: 5,
      col1: 3,
    });
  });

  it('tests containment on a reversed range', () => {
    const r = { row0: 4, col0: 2, row1: 2, col1: 1 };
    expect(rangeContains(r, 3, 1)).toBe(true);
    expect(rangeContains(r, 5, 1)).toBe(false);
    expect(rangeContains(r, 3, 3)).toBe(false);
  });

  it('clamps a cell to the grid', () => {
    expect(clampCell(-1, 9, 10, 3)).toEqual({ row: 0, col: 2 });
    expect(clampCell(0, 0, 0, 3)).toBeNull();
  });
});

describe('sortOrder', () => {
  const rows: Cell[][] = [[10], [null], ['item10'], [2], ['item2'], [null], [2], [true]];

  it('sorts ascending with nulls last and ties in arrival order', () => {
    expect(sortOrder(rows, 0, 'asc')).toEqual([7, 3, 6, 0, 4, 2, 1, 5]);
  });

  it('keeps nulls last when descending', () => {
    expect(sortOrder(rows, 0, 'desc')).toEqual([2, 4, 0, 3, 6, 7, 1, 5]);
  });

  it('compares text numeric-aware and cut cells by their kept text', () => {
    const cut: Cell = { cut: 'b', fullLength: 99_999, binary: false };
    expect(compareCells('a2', 'a10')).toBeLessThan(0);
    expect(compareCells(cut, 'a')).toBeGreaterThan(0);
    expect(compareCells(3, 'a')).toBeLessThan(0);
  });

  it('treats a missing cell as NULL', () => {
    expect(sortOrder([[1], [], [0]], 0, 'asc')).toEqual([2, 0, 1]);
  });
});

describe('filterOrder', () => {
  const rows: Cell[][] = [
    [1, 'Alpha'],
    [2, null],
    [3, 'beta'],
    [4, { cut: 'ALPHABET soup', fullLength: 99_999, binary: false }],
    [5, 'gamma'],
  ];
  const identity = rows.map((_, i) => i);

  it('matches a substring case-insensitively in any column', () => {
    expect(filterOrder(rows, identity, 'alpha')).toEqual([0, 3]);
    expect(filterOrder(rows, identity, 'BETA')).toEqual([2]);
    expect(filterOrder(rows, identity, '3')).toEqual([2]);
  });

  it('never matches NULL', () => {
    expect(filterOrder(rows, identity, 'null')).toEqual([]);
    expect(filterOrder([[null]], [0], '')).toEqual([0]);
  });

  it('matches a cut value on its kept text only', () => {
    expect(filterOrder(rows, identity, 'soup')).toEqual([3]);
    expect(filterOrder(rows, identity, '99999')).toEqual([]);
  });

  it('keeps the order it is given, so a filter after a sort stays sorted', () => {
    const sorted = sortOrder(rows, 1, 'desc');
    expect(filterOrder(rows, sorted, 'a')).toEqual(sorted.filter((i) => [0, 2, 3, 4].includes(i)));
    expect(filterOrder(rows, [4, 2, 0], 'a')).toEqual([4, 2, 0]);
    expect(filterOrder(rows, [4, 2, 0], 'et')).toEqual([2]);
  });

  it('keeps everything for blank text, as a copy', () => {
    const order = [4, 3, 2, 1, 0];
    const kept = filterOrder(rows, order, '');
    expect(kept).toEqual(order);
    expect(kept).not.toBe(order);
    expect(filterOrder(rows, order, '   ')).toEqual(order);
  });

  it('treats a missing cell as NULL and returns nothing when no row matches', () => {
    expect(filterOrder([[1], []], [0, 1], 'x')).toEqual([]);
  });
});

describe('nextSort', () => {
  it('cycles ascending, descending, off, and restarts on another column', () => {
    const a = nextSort(null, 2);
    expect(a).toEqual({ col: 2, direction: 'asc' });
    const d = nextSort(a, 2);
    expect(d).toEqual({ col: 2, direction: 'desc' });
    expect(nextSort(d, 2)).toBeNull();
    expect(nextSort(d, 1)).toEqual({ col: 1, direction: 'asc' });
  });
});

describe('alignsRight', () => {
  it('right-aligns numbers and numeric-typed text', () => {
    expect(alignsRight(5, col('n'))).toBe(true);
    expect(alignsRight('123456789012345678901', col('n', 'NUMERIC'))).toBe(true);
    expect(alignsRight('12', col('n', 'TEXT'))).toBe(false);
    expect(alignsRight(null, col('n', 'INTEGER'))).toBe(false);
  });
});

describe('initialColumnWidth', () => {
  it('fits the header and sample, within bounds', () => {
    expect(initialColumnWidth(col('id', 'INT'), [1, 2])).toBe(48);
    expect(initialColumnWidth(col('name'), ['abcdefghijklmnopqrst'])).toBe(20 * 7 + 16);
    expect(initialColumnWidth(col('x'), ['y'.repeat(500)])).toBe(320);
  });
});

describe('viewerText', () => {
  it('pretty-prints JSON and leaves other text alone', () => {
    expect(viewerText('{"a":1}', false)).toEqual({ text: '{\n  "a": 1\n}', pretty: true });
    expect(viewerText('{not json', false)).toEqual({ text: '{not json', pretty: false });
    expect(viewerText('hello', false)).toEqual({ text: 'hello', pretty: false });
    expect(viewerText('42', true)).toEqual({ text: '42', pretty: true });
  });
});
