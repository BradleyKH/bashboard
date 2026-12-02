import { describe, expect, it } from 'vitest';
import type { Cell, ColumnInfo } from './databaseModel';
import { toJsonView } from './databaseModel';
import { rowFields, rowJson } from './rowViewerModel';

const col = (name: string, typeName = 'text', json = false): ColumnInfo => ({
  name,
  typeName,
  nullable: null,
  json,
});

describe('rowFields', () => {
  it('shapes each cell with its column name and type', () => {
    const fields = rowFields([col('id', 'int4'), col('ok', 'bool'), col('name')], [7, false, 'ann']);
    expect(fields).toEqual([
      { name: 'id', typeName: 'int4', text: '7', isNull: false, isEmpty: false, cut: false },
      { name: 'ok', typeName: 'bool', text: 'false', isNull: false, isEmpty: false, cut: false },
      { name: 'name', typeName: 'text', text: 'ann', isNull: false, isEmpty: false, cut: false },
    ]);
  });

  it('marks NULL apart from an empty string', () => {
    const [a, b] = rowFields([col('a'), col('b')], [null, '']);
    expect(a).toMatchObject({ text: '', isNull: true, isEmpty: false });
    expect(b).toMatchObject({ text: '', isNull: false, isEmpty: true });
  });

  it('keeps the kept part of a cut value and flags it', () => {
    const [f] = rowFields([col('body')], [{ cut: 'abc', fullLength: 100000, binary: false }]);
    expect(f).toMatchObject({ text: 'abc', cut: true, isNull: false });
  });

  it('reads a row shorter than the columns as NULLs', () => {
    const fields = rowFields([col('a'), col('b')], ['x']);
    expect(fields[1]).toMatchObject({ isNull: true });
  });
});

describe('rowJson', () => {
  it('is pretty JSON that round-trips', () => {
    const columns = [col('id', 'int4'), col('name'), col('gone')];
    const row: Cell[] = [1, 'a "q"\nline', null];
    const text = rowJson(columns, row);
    expect(text).toContain('\n  "id": 1');
    expect(JSON.parse(text)).toEqual({ id: 1, name: 'a "q"\nline', gone: null });
  });

  it('keys duplicate and empty names as toJsonView does', () => {
    const columns = [col('x'), col('x'), col(''), col('x')];
    const row: Cell[] = [1, 2, 3, 4];
    const parsed = JSON.parse(rowJson(columns, row)) as Record<string, unknown>;
    expect(parsed).toEqual({ x: 1, x_2: 2, column3: 3, x_3: 4 });
    expect(Object.keys(parsed)).toEqual(Object.keys(toJsonView({ columns, rows: [row] })[0]));
  });

  it('parses JSON columns and keeps a cut value as text', () => {
    const columns = [col('doc', 'jsonb', true), col('cutdoc', 'jsonb', true)];
    const row: Cell[] = ['{"a":[1,2]}', { cut: '{"a":', fullLength: 99999, binary: false }];
    expect(JSON.parse(rowJson(columns, row))).toEqual({ doc: { a: [1, 2] }, cutdoc: '{"a":' });
  });
});
