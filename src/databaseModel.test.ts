import { describe, expect, it } from 'vitest';
import {
  applyRunEvent,
  footerText,
  newRunState,
  statementAt,
  toJsonView,
  toTsv,
  type Cell,
  type ColumnInfo,
  type RunEvent,
} from './databaseModel';

const col = (name: string, json = false): ColumnInfo => ({
  name,
  typeName: 'TEXT',
  nullable: null,
  json,
});

describe('statementAt', () => {
  it('returns the statement holding the cursor, without its semicolon', () => {
    const sql = 'select 1;\nselect 2;\nselect 3;';
    expect(statementAt(sql, 12)).toEqual({ text: 'select 2', start: 10 });
    expect(statementAt(sql, 2)).toEqual({ text: 'select 1', start: 0 });
  });

  it('keeps a semicolon inside strings, identifiers, brackets, and comments', () => {
    const sql = [
      "select 'a;b', \"c;d\", [e;f], `g;h`;",
      '-- not; a split',
      '/* nor; this */ select 2;',
    ].join('\n');
    expect(statementAt(sql, 5)?.text).toBe("select 'a;b', \"c;d\", [e;f], `g;h`");
    expect(statementAt(sql, sql.length - 3)?.text).toBe(
      '-- not; a split\n/* nor; this */ select 2',
    );
  });

  it('treats doubled quotes as escapes', () => {
    const sql = "select 'it''s; fine'; select 2";
    expect(statementAt(sql, 3)?.text).toBe("select 'it''s; fine'");
    expect(statementAt(sql, sql.length)?.text).toBe('select 2');
  });

  it('lets a cursor just after a semicolon belong to the statement it ends', () => {
    const sql = 'select 1; select 2';
    expect(statementAt(sql, 9)).toEqual({ text: 'select 1', start: 0 });
    expect(statementAt(sql, 10)).toEqual({ text: 'select 2', start: 10 });
  });

  it('puts a cursor on the next line in the next statement', () => {
    const sql = 'select 1;\n\nselect 2;';
    expect(statementAt(sql, 10)).toEqual({ text: 'select 2', start: 11 });
  });

  it('falls back to the last statement in trailing blank space or comments', () => {
    const sql = 'select 1;\n-- done\n  ';
    expect(statementAt(sql, sql.length)).toEqual({ text: 'select 1', start: 0 });
  });

  it('returns null for text with no statement', () => {
    expect(statementAt('', 0)).toBeNull();
    expect(statementAt('  -- nothing\n/* here */ ;', 3)).toBeNull();
  });

  it('keeps a trigger body together', () => {
    const sql =
      'create trigger t after insert on a begin update b set n = case when 1 then 2 end; insert into c values (1); end; select 1;';
    const hit = statementAt(sql, 10);
    expect(hit?.text.endsWith('end')).toBe(true);
    expect(hit?.text.startsWith('create trigger')).toBe(true);
    expect(statementAt(sql, sql.length)?.text).toBe('select 1');
  });

  it('does not treat BEGIN TRANSACTION as a body', () => {
    const sql = 'begin; select 1;';
    expect(statementAt(sql, 2)?.text).toBe('begin');
  });

  it('handles an unterminated string or comment as running to the end', () => {
    expect(statementAt("select 'oops; x", 3)?.text).toBe("select 'oops; x");
    expect(statementAt('select 1 /* open; x', 3)?.text).toBe('select 1 /* open; x');
  });

  it('starts the statement after leading whitespace so error offsets map back', () => {
    expect(statementAt('  \n  select 1', 5)).toEqual({ text: 'select 1', start: 5 });
  });
});

describe('applyRunEvent', () => {
  it('folds two results, messages, an error, and done', () => {
    const state = newRunState();
    const events: RunEvent[] = [
      { type: 'resultStart', resultIndex: 0, columns: [col('a'), col('b')] },
      { type: 'rows', resultIndex: 0, rows: [[1, 'x'], [2, 'y']] },
      { type: 'rows', resultIndex: 0, rows: [[3, 'z']] },
      { type: 'resultEnd', resultIndex: 0, rowCount: 3, more: true },
      { type: 'message', text: 'notice' },
      { type: 'resultStart', resultIndex: 1, columns: [col('c')] },
      { type: 'rows', resultIndex: 1, rows: [[null]] },
      { type: 'resultEnd', resultIndex: 1, rowCount: 1, more: false },
      { type: 'error', message: 'near "x": syntax error', code: '1', offset: 17 },
      { type: 'error', message: 'later', code: null, offset: null },
      { type: 'done', elapsedMs: 12, inTransaction: false, cancelled: false },
    ];
    for (const e of events) applyRunEvent(state, e);
    expect(state.results).toHaveLength(2);
    expect(state.results[0].rows).toEqual([[1, 'x'], [2, 'y'], [3, 'z']]);
    expect(state.results[0]).toMatchObject({ rowCount: 3, more: true, ended: true });
    expect(state.results[1]).toMatchObject({ rowCount: 1, more: false, ended: true });
    expect(state.messages).toEqual(['notice']);
    expect(state.error).toEqual({ message: 'near "x": syntax error', code: '1', offset: 17 });
    expect(state.done).toEqual({ elapsedMs: 12, inTransaction: false, cancelled: false });
  });

  it('appends a fetch-more batch to an ended result and ends it again', () => {
    const state = newRunState();
    applyRunEvent(state, { type: 'resultStart', resultIndex: 0, columns: [col('a')] });
    applyRunEvent(state, { type: 'rows', resultIndex: 0, rows: [[1]] });
    applyRunEvent(state, { type: 'resultEnd', resultIndex: 0, rowCount: 1, more: true });
    applyRunEvent(state, { type: 'rows', resultIndex: 0, rows: [[2]] });
    expect(state.results[0]).toMatchObject({ rowCount: 2, ended: false });
    applyRunEvent(state, { type: 'resultEnd', resultIndex: 0, rowCount: 2, more: false });
    expect(state.results[0]).toMatchObject({ rowCount: 2, more: false, ended: true });
  });

  it('ignores rows for a result that never started', () => {
    const state = newRunState();
    applyRunEvent(state, { type: 'rows', resultIndex: 3, rows: [[1]] });
    applyRunEvent(state, { type: 'resultEnd', resultIndex: 3, rowCount: 1, more: false });
    expect(state.results).toHaveLength(0);
  });
});

describe('toJsonView', () => {
  it('keys rows by column name, shows cut cells as their text, and parses JSON columns', () => {
    const view = toJsonView({
      columns: [col('id'), col('doc', true), col('bad', true), col('big'), col('n')],
      rows: [[1, '{"a":[1,2]}', '{oops', { cut: 'abc', fullLength: 99999, binary: false }, null]],
    });
    expect(view).toEqual([{ id: 1, doc: { a: [1, 2] }, bad: '{oops', big: 'abc', n: null }]);
  });

  it('keeps duplicate and empty column names apart', () => {
    const view = toJsonView({ columns: [col('a'), col('a'), col('')], rows: [[1, 2, 3]] });
    expect(view).toEqual([{ a: 1, a_2: 2, column3: 3 }]);
  });
});

describe('toTsv', () => {
  const columns = [col('id'), col('note'), col('flag')];
  const rows: Cell[][] = [
    [1, 'plain', true],
    [2, 'a\tb', null],
    [3, 'line1\nline2', false],
    [4, 'say "hi"', { cut: 'cutvalue', fullLength: 70000, binary: false }],
  ];

  it('joins cells with tabs and rows with newlines, NULL as empty', () => {
    expect(toTsv({ columns, rows }, { row0: 0, col0: 0, row1: 0, col1: 2 }, false)).toBe(
      '1\tplain\ttrue',
    );
    expect(toTsv({ columns, rows }, { row0: 1, col0: 2, row1: 1, col1: 2 }, false)).toBe('');
  });

  it('quotes fields holding tabs, newlines, or quotes', () => {
    const out = toTsv({ columns, rows }, { row0: 1, col0: 1, row1: 3, col1: 1 }, false);
    expect(out).toBe('"a\tb"\n"line1\nline2"\n"say ""hi"""');
  });

  it('adds a header line and accepts corners in either order', () => {
    const out = toTsv({ columns, rows }, { row0: 1, col0: 1, row1: 0, col1: 0 }, true);
    expect(out).toBe('id\tnote\n1\tplain\n2\t"a\tb"');
  });

  it('clamps a range past the data and shows cut cells as their text', () => {
    const out = toTsv({ columns, rows }, { row0: 3, col0: 2, row1: 99, col1: 99 }, false);
    expect(out).toBe('cutvalue');
  });
});

describe('footerText', () => {
  const ended = (rowCount: number, more: boolean) => ({ rows: [], rowCount, more, ended: true });

  it('reads like the design example', () => {
    expect(footerText(ended(1000, true), 132)).toBe('1,000 rows, more available · 132 ms');
  });

  it('uses the singular and drops the more note', () => {
    expect(footerText(ended(1, false), 5)).toBe('1 row · 5 ms');
  });

  it('shows seconds for slow runs and omits the time while running', () => {
    expect(footerText(ended(2, false), 2400)).toBe('2 rows · 2.4 s');
    expect(footerText({ rows: [[1], [2], [3]], rowCount: 0, more: false, ended: false }, null)).toBe(
      '3 rows',
    );
  });
});
