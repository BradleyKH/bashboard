import { describe, expect, it } from 'vitest';
import type { Dialect } from './sqlDialect';
import { classify, confirmationsFor, type ConfirmOptions } from './writeClassifier';

const keywords = (sql: string, dialect: Dialect = 'postgres') =>
  classify(sql, dialect).map((s) => s.keyword);

const safe: ConfirmOptions = { prod: false, sqlServerReadOnly: false, confirmWrites: true };
const prod: ConfirmOptions = { prod: true, sqlServerReadOnly: false, confirmWrites: false };

describe('classify', () => {
  it('reads the first keyword of each statement, past comments', () => {
    const sql = '-- note\nselect 1;\n/* x */ Delete from t where a = 1; update t set a = 1';
    expect(keywords(sql)).toEqual(['SELECT', 'DELETE', 'UPDATE']);
  });

  it('skips a leading CTE list to the main statement', () => {
    expect(keywords('with a as (select 1), b(x) as (select 2) delete from t where id in (select x from b)')).toEqual([
      'DELETE',
    ]);
    expect(keywords('WITH RECURSIVE r AS (SELECT 1 UNION ALL SELECT n + 1 FROM r) SELECT * FROM r')).toEqual([
      'SELECT',
    ]);
    expect(keywords('with x as materialized (update t set a = 1 returning *) insert into u select * from x')).toEqual([
      'INSERT',
    ]);
  });

  it('reports a write in a CTE body when the main statement only reads', () => {
    expect(keywords('WITH x AS (DELETE FROM t RETURNING *) SELECT * FROM x')).toEqual(['DELETE']);
    expect(keywords('with x as materialized (delete from t returning *) select 1')).toEqual(['DELETE']);
    expect(keywords('with x as not materialized (insert into t values (1) returning *) select 1')).toEqual([
      'INSERT',
    ]);
    expect(keywords('with a as (select 1), b as (update t set a = 1 returning *) select * from b')).toEqual([
      'UPDATE',
    ]);
    expect(keywords('with x as (merge into t using s on true when matched then delete) select 1')).toEqual(['MERGE']);
    expect(keywords('with a as (with b as (delete from t returning *) select * from b) select * from a')).toEqual([
      'DELETE',
    ]);
    expect(keywords('with x as (delete from t returning *) table x')).toEqual(['DELETE']);
    // A column list is not a body, and a write main statement keeps its own keyword.
    expect(keywords('with b(delete) as (select 1) select * from b')).toEqual(['SELECT']);
    expect(keywords("with x as (select 'delete') select * from x")).toEqual(['SELECT']);
  });

  it("takes a CTE body's WHERE, preferring an unfiltered UPDATE or DELETE", () => {
    const [a] = classify('with x as (delete from t where id = 1 returning *) select * from x where true', 'postgres');
    expect([a.keyword, a.hasWhere]).toEqual(['DELETE', true]);
    const [b] = classify('with x as (delete from t returning *) select * from x where true', 'postgres');
    expect([b.keyword, b.hasWhere]).toEqual(['DELETE', false]);
    const [c] = classify(
      'with x as (insert into u values (1) returning *), y as (delete from t using (select 1 where true) s) select 1',
      'postgres',
    );
    expect([c.keyword, c.hasWhere]).toEqual(['DELETE', false]);
  });

  it('is not fooled by keywords in strings, quoted names, or dollar quotes', () => {
    expect(keywords("select 'delete from t; drop table t'")).toEqual(['SELECT']);
    expect(keywords('select 1 as "drop"; select 2')).toEqual(['SELECT', 'SELECT']);
    expect(keywords('do $$ begin delete from t; end $$; select 1')).toEqual(['DO', 'SELECT']);
  });

  it('finds a top-level WHERE only', () => {
    const [a, b, c] = classify(
      'delete from t where a = 1; delete from t where id in (select id from u where x); delete from t',
      'postgres',
    );
    expect([a.hasWhere, b.hasWhere, c.hasWhere]).toEqual([true, true, false]);
    const [d] = classify('update t set a = (select max(b) from u where c) ', 'postgres');
    expect(d.hasWhere).toBe(false);
  });

  it('flags SELECT INTO at the top level', () => {
    const [a, b] = classify('select a into copy from t; select (select 1) from t', 'sqlserver');
    expect([a.selectInto, b.selectInto]).toEqual([true, false]);
  });

  it('maps a statement back to its place in the script', () => {
    const sql = 'select 1;\n  drop table t';
    const [, drop] = classify(sql, 'postgres');
    expect(drop.start).toBe(sql.indexOf('drop'));
    expect(drop.text).toBe('drop table t');
  });

  it('keeps a SQLite trigger together as one CREATE', () => {
    const sql = 'create trigger t after insert on a begin delete from b; update c set x = 1; end; select 1';
    expect(keywords(sql, 'sqlite')).toEqual(['CREATE', 'SELECT']);
  });
});

describe('classify (SQL Server)', () => {
  it('splits T-SQL statements that have no semicolons', () => {
    const sql = 'select 1\nupdate t set a = 1\ndelete from u where id = 2\ninsert into v values (1)';
    expect(keywords(sql, 'sqlserver')).toEqual(['SELECT', 'UPDATE', 'DELETE', 'INSERT']);
  });

  it('splits on GO and ignores GO text in strings and comments', () => {
    expect(keywords("delete from t\nGO\nselect 'x\nGO\ny'", 'sqlserver')).toEqual(['DELETE', 'SELECT']);
    expect(keywords('/*\nGO\n*/ drop table t', 'sqlserver')).toEqual(['DROP']);
  });

  it('keeps clauses that reuse a write keyword inside their statement', () => {
    expect(
      keywords(
        'alter table c add constraint fk foreign key (a) references p(b) on delete cascade on update cascade',
        'sqlserver',
      ),
    ).toEqual(['ALTER']);
    expect(
      keywords(
        'merge t using s on t.id = s.id when matched then update set a = 1 when not matched then insert (id) values (1);',
        'sqlserver',
      ),
    ).toEqual(['MERGE']);
    expect(keywords('grant insert, update on t to u', 'sqlserver')).toEqual(['GRANT']);
    expect(keywords('alter table t drop column c', 'sqlserver')).toEqual(['ALTER']);
  });

  it('keeps a CTE with its DELETE', () => {
    const [stmt] = classify('with x as (select id from t) delete from u where id in (select id from x)', 'sqlserver');
    expect(stmt.keyword).toBe('DELETE');
    expect(stmt.hasWhere).toBe(true);
  });

  it('does not split inside brackets or a procedure body', () => {
    expect(keywords('select * from [delete]', 'sqlserver')).toEqual(['SELECT']);
    expect(keywords('create procedure p as delete from t', 'sqlserver')).toEqual(['CREATE']);
  });

  it('keeps statement offsets in the script across batches', () => {
    const sql = 'select 1\nGO\nupdate t set a = 1';
    const [, update] = classify(sql, 'sqlserver');
    expect(update.start).toBe(sql.indexOf('update'));
  });
});

describe('confirmationsFor', () => {
  const reasons = (sql: string, dialect: 'sqlite' | 'postgres' | 'sqlserver', options: ConfirmOptions) =>
    confirmationsFor(sql, dialect, options).map((c) => [c.statement.keyword, c.reason]);

  it('asks about an unfiltered UPDATE or DELETE and destructive DDL when confirmWrites is on', () => {
    const sql = 'update t set a = 1; delete from t; drop table t; truncate t; alter table t add c int';
    expect(reasons(sql, 'postgres', safe)).toEqual([
      ['UPDATE', 'no-where'],
      ['DELETE', 'no-where'],
      ['DROP', 'destructive'],
      ['TRUNCATE', 'destructive'],
      ['ALTER', 'destructive'],
    ]);
  });

  it('asks about a write hidden in a CTE under a read', () => {
    expect(reasons('with x as (delete from t returning *) select * from x', 'postgres', safe)).toEqual([
      ['DELETE', 'no-where'],
    ]);
    expect(reasons('with x as (delete from t where id = 1 returning *) select * from x', 'postgres', safe)).toEqual([]);
    expect(reasons('with x as (delete from t where id = 1 returning *) select * from x', 'postgres', prod)).toEqual([
      ['DELETE', 'write'],
    ]);
  });

  it('lets filtered writes and reads through', () => {
    const sql = 'select * from t; insert into t values (1); update t set a = 1 where id = 2; delete from t where id = 3';
    expect(reasons(sql, 'postgres', safe)).toEqual([]);
  });

  it('asks about a DELETE whose WHERE is only in a subquery, and one behind a CTE', () => {
    expect(reasons('delete from t using (select 1 where true) s', 'postgres', safe)).toEqual([
      ['DELETE', 'no-where'],
    ]);
    expect(reasons('with a as (select 1 where true) delete from t', 'postgres', safe)).toEqual([
      ['DELETE', 'no-where'],
    ]);
  });

  it('asks nothing when confirmWrites is off on an unguarded connection', () => {
    const off: ConfirmOptions = { prod: false, sqlServerReadOnly: false, confirmWrites: false };
    expect(reasons('delete from t; drop table t', 'postgres', off)).toEqual([]);
  });

  it('asks about every write on a prod connection, whatever confirmWrites says', () => {
    const sql =
      'select 1; insert into t values (1); merge into t using s on true when matched then delete; replace into t values (1); ' +
      'create table x (a int); grant select on t to u; exec p; execute p; call p(); copy t from stdin; select a into n from t';
    const got = reasons(sql, 'postgres', prod).map(([k]) => k);
    expect(got).toEqual([
      'INSERT', 'MERGE', 'REPLACE', 'CREATE', 'GRANT', 'EXEC', 'EXECUTE', 'CALL', 'COPY', 'SELECT',
    ]);
    expect(reasons('select 1; with c as (select 1) select * from c', 'postgres', prod)).toEqual([]);
  });

  it('names the more specific reason on a prod connection with confirmWrites on', () => {
    const both: ConfirmOptions = { prod: true, sqlServerReadOnly: false, confirmWrites: true };
    expect(reasons('delete from t; insert into t values (1)', 'postgres', both)).toEqual([
      ['DELETE', 'no-where'],
      ['INSERT', 'write'],
    ]);
  });

  it('guards a SQL Server read-only connection, but only for SQL Server', () => {
    const ro: ConfirmOptions = { prod: false, sqlServerReadOnly: true, confirmWrites: false };
    expect(reasons('insert into t values (1)', 'sqlserver', ro)).toEqual([['INSERT', 'write']]);
    expect(reasons('insert into t values (1)', 'postgres', ro)).toEqual([]);
  });

  it('handles T-SQL without semicolons', () => {
    const sql = 'select 1\ninsert into t values (1)\ndelete from u\nupdate v set a = 1 where id = 1';
    const ro: ConfirmOptions = { prod: false, sqlServerReadOnly: true, confirmWrites: true };
    expect(reasons(sql, 'sqlserver', ro)).toEqual([
      ['INSERT', 'write'],
      ['DELETE', 'no-where'],
      ['UPDATE', 'write'],
    ]);
  });

  it('returns the statement text so the dialog can name it', () => {
    const [c] = confirmationsFor('select 1; delete from t', 'postgres', safe);
    expect(c.statement.text).toBe('delete from t');
  });
});

describe('MySQL', () => {
  const my = (sql: string) => classify(sql, 'mysql');
  const writes = (sql: string) => confirmationsFor(sql, 'mysql', prod).map((c) => c.statement.keyword);

  it('counts each write keyword', () => {
    const cases = [
      'INSERT INTO t VALUES (1)',
      'REPLACE INTO t VALUES (1)',
      'UPDATE t SET a = 1',
      'DELETE FROM t',
      "LOAD DATA INFILE 'f' INTO TABLE t",
      'CREATE TABLE t (a int)',
      'ALTER TABLE t ADD b int',
      'DROP TABLE t',
      'TRUNCATE t',
      'RENAME TABLE a TO b',
      "GRANT SELECT ON *.* TO 'u'",
      "REVOKE SELECT ON *.* FROM 'u'",
      'CALL p()',
      'HANDLER t OPEN',
      'DO SLEEP(1)',
      'LOCK TABLES t WRITE',
    ];
    for (const sql of cases) expect(writes(sql), sql).toEqual([sql.split(' ')[0]]);
  });

  it('leaves reads and harmless session statements alone', () => {
    const reads = [
      'SELECT 1',
      'SHOW TABLES',
      'DESCRIBE t',
      'EXPLAIN SELECT 1',
      'USE shop',
      'SET NAMES utf8mb4',
      'SET @a = 1',
      'SET SESSION sql_mode = ""',
      'START TRANSACTION',
      'START TRANSACTION READ ONLY',
      'BEGIN',
      'COMMIT',
      'UNLOCK TABLES',
    ];
    for (const sql of reads) expect(writes(sql), sql).toEqual([]);
  });

  it('flags SELECT into a file or a variable, past parentheses', () => {
    expect(writes("SELECT * FROM t INTO OUTFILE '/tmp/x'")).toEqual(['SELECT']);
    expect(writes("SELECT 1 INTO DUMPFILE '/tmp/x'")).toEqual(['SELECT']);
    expect(writes('SELECT 1 INTO @v')).toEqual(['SELECT']);
    expect(writes("(SELECT 1) UNION (SELECT 2) INTO OUTFILE '/tmp/x'")).toEqual(['SELECT']);
    expect(writes('SELECT a FROM (SELECT 1 AS a) x')).toEqual([]);
  });

  it('reads past a WITH clause to the write behind it', () => {
    expect(my('WITH a AS (SELECT 1 AS id) DELETE FROM t WHERE id IN (SELECT id FROM a)')[0].keyword).toBe('DELETE');
    expect(writes('WITH a AS (SELECT 1 AS id) UPDATE t SET b = 1')).toEqual(['UPDATE']);
    expect(writes("WITH a AS (SELECT 1) SELECT * FROM a INTO OUTFILE '/tmp/x'")).toEqual(['SELECT']);
    expect(writes('WITH a AS (SELECT 1) SELECT * FROM a')).toEqual([]);
  });

  it('is not fooled by a # comment, a backtick name, or a backslash-escaped quote', () => {
    expect(writes('# drop table t\nselect 1')).toEqual([]);
    expect(writes('select 1; # drop table t;\nselect 2')).toEqual([]);
    expect(writes('select `drop;delete` from t')).toEqual([]);
    expect(writes(String.raw`select 'it\'s; drop table t'`)).toEqual([]);
    expect(writes("select 'a''; drop table t'")).toEqual([]);
    expect(writes('select 1; -- drop table t\n; delete from t')).toEqual(['DELETE']);
  });

  it('sees a write inside an executable comment', () => {
    expect(writes('/*!50000 DROP TABLE t */')).toEqual(['DROP']);
    expect(writes('select 1; /*!40101 SET NAMES utf8 */; /*M!100100 DELETE FROM t */')).toEqual(['DELETE']);
    expect(writes('/* DROP TABLE t */ select 1')).toEqual([]);
  });

  it('classifies the statements of a DELIMITER block', () => {
    const sql =
      'DELIMITER //\nCREATE PROCEDURE p()\nBEGIN\n  DELETE FROM t;\n  SELECT 1;\nEND//\nDELIMITER ;\nSELECT 2;';
    expect(my(sql).map((s) => s.keyword)).toEqual(['CREATE', 'SELECT']);
    expect(my(sql)[0].text.endsWith('END')).toBe(true);
  });

  it('flags the statements that could lift read-only', () => {
    const lifts = [
      'SET transaction_read_only = 0',
      'SET tx_read_only = OFF',
      'SET SESSION transaction_read_only = 0',
      'SET GLOBAL transaction_read_only = 0',
      'SET GLOBAL tx_read_only = 0',
      'SET PERSIST transaction_read_only = 0',
      'SET @@transaction_read_only = 0',
      'SET @@session.tx_read_only = 0',
      'SET @@GLOBAL.transaction_read_only = 0',
      'SET @x = 1, @@session.tx_read_only = 0',
      'SET TRANSACTION READ WRITE',
      'SET SESSION TRANSACTION READ WRITE',
      'SET GLOBAL TRANSACTION READ WRITE',
      'SET GLOBAL TRANSACTION ISOLATION LEVEL READ COMMITTED, READ WRITE',
      'SET SESSION TRANSACTION ISOLATION LEVEL SERIALIZABLE',
      'SET TRANSACTION ISOLATION LEVEL SERIALIZABLE',
      'SET GLOBAL TRANSACTION READ ONLY',
      'START TRANSACTION READ WRITE',
      'start transaction with consistent snapshot, read write',
    ];
    for (const sql of lifts) {
      expect(my(sql)[0].liftsReadOnly, sql).toBe(true);
      expect(writes(sql), sql).toEqual([sql.split(' ')[0].toUpperCase()]);
    }
  });

  it('applies the confirmation reasons like any other engine', () => {
    const sql = 'delete from t; drop table u; truncate v; load data infile "f" into table t';
    const reasons = confirmationsFor(sql, 'mysql', safe).map((c) => [c.statement.keyword, c.reason]);
    expect(reasons).toEqual([
      ['DELETE', 'no-where'],
      ['DROP', 'destructive'],
      ['TRUNCATE', 'destructive'],
    ]);
  });

  it('does not use the MySQL-only writes on other engines', () => {
    expect(confirmationsFor('lock table t', 'postgres', prod)).toEqual([]);
    expect(confirmationsFor('set tx_read_only = 0', 'postgres', prod)).toEqual([]);
  });
});
