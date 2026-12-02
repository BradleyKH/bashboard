import { describe, expect, it } from 'vitest';
import {
  countRowsSql,
  dialectFor,
  goBatches,
  qualifiedName,
  quoteIdent,
  selectTopSql,
  splitStatements,
  statementAt,
} from './sqlDialect';

describe('quoting and browse queries', () => {
  it('maps engines to dialects', () => {
    expect(dialectFor('sqlite')).toBe('sqlite');
    expect(dialectFor('postgres')).toBe('postgres');
    expect(dialectFor('sqlserver')).toBe('sqlserver');
    expect(dialectFor('mysql')).toBe('mysql');
  });

  it('doubles the closing quote character', () => {
    expect(quoteIdent('postgres', 'a"b')).toBe('"a""b"');
    expect(quoteIdent('sqlite', 'x')).toBe('"x"');
    expect(quoteIdent('sqlserver', 'a]b')).toBe('[a]]b]');
    expect(quoteIdent('mysql', 'a`b')).toBe('`a``b`');
  });

  it('qualifies a path', () => {
    expect(qualifiedName('postgres', ['public', 'orders'])).toBe('"public"."orders"');
    expect(qualifiedName('sqlserver', ['dbo', 'orders'])).toBe('[dbo].[orders]');
    expect(qualifiedName('mysql', ['shop', 'orders'])).toBe('`shop`.`orders`');
  });

  it('builds the top-rows and count queries', () => {
    expect(selectTopSql('sqlserver', 'dbo', 'orders', 1000)).toBe('SELECT TOP (1000) * FROM [dbo].[orders]');
    expect(selectTopSql('postgres', 's', 't', 1000)).toBe('SELECT * FROM "s"."t" LIMIT 1000');
    expect(selectTopSql('sqlite', null, 't', 50)).toBe('SELECT * FROM "t" LIMIT 50');
    expect(countRowsSql('sqlserver', 'dbo', 't')).toBe('SELECT COUNT_BIG(*) FROM [dbo].[t]');
    expect(countRowsSql('postgres', 's', 't')).toBe('SELECT COUNT(*) FROM "s"."t"');
    expect(selectTopSql('mysql', 'shop', 'orders', 1000)).toBe('SELECT * FROM `shop`.`orders` LIMIT 1000');
    expect(countRowsSql('mysql', 'shop', 'orders')).toBe('SELECT COUNT(*) FROM `shop`.`orders`');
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

describe('statementAt (MySQL)', () => {
  const at = (sql: string, cursor = 3) => statementAt(sql, cursor, 'mysql')?.text;
  const all = (sql: string) => splitStatements(sql, 'mysql').map((s) => sql.slice(s.start, s.end));

  it('keeps a semicolon inside a backtick identifier, with doubled backticks as an escape', () => {
    expect(at('select `a;b` from t; select 2')).toBe('select `a;b` from t');
    expect(at('select `a``;b` from t; select 2')).toBe('select `a``;b` from t');
  });

  it('hides a statement behind a # comment', () => {
    // The comment travels with the statement after it, which is all the server sees of it.
    expect(all('select 1; # drop table t;\nselect 2')).toEqual(['select 1', '# drop table t;\nselect 2']);
    expect(splitStatements('select 1; # drop table t;\nselect 2', 'mysql').map((s) => s.tokens.length)).toEqual([2, 2]);
    expect(all('# drop table t\nselect 2')).toEqual(['# drop table t\nselect 2']);
  });

  it('reads -- as a comment only when whitespace follows', () => {
    expect(splitStatements('select 1; -- drop table t;\nselect 2', 'mysql').map((s) => s.tokens.length)).toEqual([2, 2]);
    expect(splitStatements('select 1;--\nselect 2', 'mysql').map((s) => s.tokens.length)).toEqual([2, 2]);
    expect(all('select 1--1; select 2')).toEqual(['select 1--1', 'select 2']);
    expect(splitStatements('select 5 --', 'mysql')[0].tokens.map((t) => t.kind)).toEqual(['word', 'word']);
  });

  it('lets a backslash escape a quote in both string kinds', () => {
    expect(at(String.raw`select 'it\'s; ok'; select 2`)).toBe(String.raw`select 'it\'s; ok'`);
    expect(at(String.raw`select "say \"hi;\""; select 2`)).toBe(String.raw`select "say \"hi;\""`);
    expect(at(`select 'it''s; ok'; select 2`)).toBe(`select 'it''s; ok'`);
  });

  it('does not nest block comments', () => {
    expect(all('select 1 /* a /* b; */ c; */; select 2')).toEqual(['select 1 /* a /* b; */ c', '*/', 'select 2']);
  });

  it('reads the contents of an executable comment as code', () => {
    const sql = 'select 1; /*!50000 drop table t */; select 2';
    const spans = splitStatements(sql, 'mysql');
    expect(spans.map((s) => s.tokens.map((t) => sql.slice(t.start, t.end)))).toEqual([
      ['select', '1'],
      ['drop', 'table', 't'],
      ['select', '2'],
    ]);
    // A plain comment around the same text is not code.
    expect(all('/* drop table t */ select 1')).toEqual(['/* drop table t */ select 1']);
    expect(splitStatements('/* drop table t */', 'mysql')).toEqual([]);
  });

  it('reads a MariaDB /*M! comment as code, and a quoted ; inside one as a string', () => {
    const sql = "/*M!100100 select ';' */; select 2";
    expect(splitStatements(sql, 'mysql').map((s) => s.tokens.length)).toEqual([2, 2]);
  });

  it('does not treat a bracket as a quote', () => {
    expect(all('select a[1; select 2')).toEqual(['select a[1', 'select 2']);
  });

  it('follows DELIMITER lines, which are not statements', () => {
    const sql = [
      'select 1;',
      'DELIMITER //',
      'create procedure p()',
      'begin',
      '  select 2;',
      '  select 3;',
      'end//',
      'delimiter ;',
      'select 4;',
    ].join('\n');
    const proc = 'create procedure p()\nbegin\n  select 2;\n  select 3;\nend';
    expect(all(sql)).toEqual(['select 1', proc, 'select 4']);
    // The cursor lands on the whole procedure from inside its body.
    expect(at(sql, sql.indexOf('select 3'))).toBe(proc);
    expect(at(sql, sql.length)).toBe('select 4');
  });

  it('accepts a multi-character delimiter, any case, and CRLF lines', () => {
    const sql = 'DeLiMiTeR $$\r\nselect 1; select 2$$\r\nDELIMITER ;\r\nselect 3;';
    expect(all(sql)).toEqual(['select 1; select 2', 'select 3']);
    // A word glued to the terminator splits around it.
    expect(all('delimiter $$\nselect 1$$select 2$$')).toEqual(['select 1', 'select 2']);
  });

  it('ends a statement left open by a DELIMITER line, and needs the line to start with it', () => {
    expect(all('select 1\ndelimiter //\nselect 2//')).toEqual(['select 1', 'select 2']);
    expect(all('select delimiter //; select 2')).toEqual(['select delimiter //', 'select 2']);
  });

  it('keeps a delimiter inside a string or comment from ending a statement', () => {
    expect(all("delimiter //\nselect '//', `a//b` /* // */ # //\n from t//")).toEqual([
      "select '//', `a//b` /* // */ # //\n from t",
    ]);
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
