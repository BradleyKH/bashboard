import { describe, expect, it } from 'vitest';
import {
  countRowsSql,
  dialectFor,
  goBatches,
  qualifiedName,
  quoteIdent,
  selectTopSql,
  statementAt,
} from './sqlDialect';

describe('quoting and browse queries', () => {
  it('maps engines to dialects', () => {
    expect(dialectFor('sqlite')).toBe('sqlite');
    expect(dialectFor('postgres')).toBe('postgres');
    expect(dialectFor('sqlserver')).toBe('sqlserver');
  });

  it('doubles the closing quote character', () => {
    expect(quoteIdent('postgres', 'a"b')).toBe('"a""b"');
    expect(quoteIdent('sqlite', 'x')).toBe('"x"');
    expect(quoteIdent('sqlserver', 'a]b')).toBe('[a]]b]');
  });

  it('qualifies a path', () => {
    expect(qualifiedName('postgres', ['public', 'orders'])).toBe('"public"."orders"');
    expect(qualifiedName('sqlserver', ['dbo', 'orders'])).toBe('[dbo].[orders]');
  });

  it('builds the top-rows and count queries', () => {
    expect(selectTopSql('sqlserver', 'dbo', 'orders', 1000)).toBe('SELECT TOP (1000) * FROM [dbo].[orders]');
    expect(selectTopSql('postgres', 's', 't', 1000)).toBe('SELECT * FROM "s"."t" LIMIT 1000');
    expect(selectTopSql('sqlite', null, 't', 50)).toBe('SELECT * FROM "t" LIMIT 50');
    expect(countRowsSql('sqlserver', 'dbo', 't')).toBe('SELECT COUNT_BIG(*) FROM [dbo].[t]');
    expect(countRowsSql('postgres', 's', 't')).toBe('SELECT COUNT(*) FROM "s"."t"');
  });
});

describe('statementAt (SQLite)', () => {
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

describe('statementAt (Postgres)', () => {
  it('keeps a semicolon inside a dollar-quoted body', () => {
    const sql = 'create function f() returns int as $$ select 1; select 2; $$ language sql; select 3;';
    expect(statementAt(sql, 10, 'postgres')?.text).toBe(
      'create function f() returns int as $$ select 1; select 2; $$ language sql',
    );
    expect(statementAt(sql, sql.length, 'postgres')?.text).toBe('select 3');
  });

  it('matches dollar quotes by tag', () => {
    const sql = 'do $body$ begin perform $$x;$$; end $body$; select 1;';
    expect(statementAt(sql, 5, 'postgres')?.text).toBe('do $body$ begin perform $$x;$$; end $body$');
  });

  it('does not read a $1 parameter as a quote', () => {
    expect(statementAt('select $1; select $2;', 3, 'postgres')?.text).toBe('select $1');
  });

  it('lets a backslash escape a quote in an E string only', () => {
    const escaped = String.raw`select E'it\'s; ok'; select 2`;
    expect(statementAt(escaped, 3, 'postgres')?.text).toBe(String.raw`select E'it\'s; ok'`);
    // In a plain string the backslash is literal, so the next quote closes it.
    const plain = String.raw`select 'a\'; select 2`;
    expect(statementAt(plain, 3, 'postgres')?.text).toBe(String.raw`select 'a\'`);
  });

  it('nests block comments', () => {
    const sql = 'select 1 /* a /* b; */ c; */; select 2';
    expect(statementAt(sql, 3, 'postgres')?.text).toBe('select 1 /* a /* b; */ c; */');
  });

  it('treats a bracket as array syntax, not a quote', () => {
    expect(statementAt('select a[1]; select 2', 3, 'postgres')?.text).toBe('select a[1]');
  });
});

describe('statementAt (SQL Server)', () => {
  const sql = 'select 1;\nselect 2\nGO\nselect 3\ngo 2\nselect 4';

  it('returns the GO batch around the cursor, semicolons and all', () => {
    expect(statementAt(sql, 3, 'sqlserver')).toEqual({ text: 'select 1;\nselect 2', start: 0 });
    expect(statementAt(sql, sql.indexOf('select 3') + 2, 'sqlserver')).toEqual({
      text: 'select 3',
      start: sql.indexOf('select 3'),
    });
    expect(statementAt(sql, sql.length, 'sqlserver')?.text).toBe('select 4');
  });

  it('puts a cursor on a GO line in the batch above it', () => {
    expect(statementAt(sql, sql.indexOf('GO') + 1, 'sqlserver')?.text).toBe('select 1;\nselect 2');
  });

  it('is null with nothing but GO lines and comments', () => {
    expect(statementAt('GO\n-- nothing\nGO', 3, 'sqlserver')).toBeNull();
  });
});

describe('goBatches', () => {
  it('splits on GO lines, any case, with an optional count', () => {
    const sql = 'select 1\nGO\n\nselect 2\ngo\nselect 3\nGO 3\n';
    expect(goBatches(sql)).toEqual([
      { text: 'select 1', start: 0, count: 1 },
      { text: 'select 2', start: sql.indexOf('select 2'), count: 1 },
      { text: 'select 3', start: sql.indexOf('select 3'), count: 3 },
    ]);
  });

  it('runs the last batch even without a closing GO', () => {
    const sql = 'select 1\nGO\nselect 2';
    expect(goBatches(sql)).toEqual([
      { text: 'select 1', start: 0, count: 1 },
      { text: 'select 2', start: sql.indexOf('select 2'), count: 1 },
    ]);
  });

  it('does not split on a GO inside a string, a comment, or a bracketed name', () => {
    expect(goBatches("select 'a\nGO\nb'")).toHaveLength(1);
    expect(goBatches('select 1 /*\nGO\n*/ ')).toHaveLength(1);
    expect(goBatches('select [a\nGO\nb]')).toHaveLength(1);
  });

  it('does not split on GO with other text on its line', () => {
    expect(goBatches('select 1\nGO select 2')).toHaveLength(1);
    expect(goBatches('select 1\nx GO\n')).toHaveLength(1);
    expect(goBatches('select 1\nGOTO end\n')).toHaveLength(1);
  });

  it('allows a trailing comment on the GO line and CRLF line ends', () => {
    const sql = 'select 1\r\nGO 2 -- twice\r\nselect 2';
    expect(goBatches(sql)).toEqual([
      { text: 'select 1', start: 0, count: 2 },
      { text: 'select 2', start: sql.indexOf('select 2'), count: 1 },
    ]);
  });

  it('drops batches with no code', () => {
    const sql = 'GO\n-- nothing\nGO\nselect 1';
    expect(goBatches(sql)).toEqual([{ text: 'select 1', start: sql.indexOf('select 1'), count: 1 }]);
    expect(goBatches('')).toEqual([]);
  });
});
