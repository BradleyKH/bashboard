# Database

Section numbers are ids shared across `docs/design/`; [the index](README.md#index) maps each to its file.

The Database pane connects to a saved database and runs SQL from an editor into a results grid,
with a schema tree beside the editor. It opens PostgreSQL (including Azure Database for PostgreSQL
and Amazon RDS), SQL Server (local, Azure SQL, and RDS), MySQL (5.7 and later, including RDS),
MariaDB (10.5 and later), and SQLite.
Connection strings, a repo's config files, and `bb db` bring connections and queries to the pane
from outside it; each is a paragraph of 3.36 and a section of 4.33.

**Scope.** The pane is a query scratchpad with a schema tree and a result grid, enough to check
what an agent's migration did or what a failing test saw without leaving Bashboard. It does not
edit cells in the grid, design tables, draw ER diagrams, administer users and roles, show query
plans, back up or restore, or run schema migrations: each of those is a product of its own, and
the agent beside the pane writes the SQL for most of them.

## 3.36 Database (`src-tauri/src/database/`)

`mod.rs` holds the `Session` trait and `open_session`, `types.rs` the wire format, the connection
record, `Secret`, and `Credential`, and one module per engine implements the trait. `tls.rs` and
`token.rs` are shared by the server engines, `export.rs` formats results, `history.rs` keeps each
connection's query history, `conn_string.rs` and `repo_scan.rs` read connection strings, and
`classify.rs` is the agent queries' write check (all below). `commands/` holds the Tauri commands
(`mod.rs`) and the state behind them: `state.rs` for panes and runs, `auth.rs` for credentials,
`metadata.rs` for the schema tree's sessions, `proposals.rs` for proposed connections, and
`agent_query.rs` for `bb db query`. The page never sends a connection
record: `db_connect` takes a connection id and the core reads the record from `connections.json`
(3.7), so a pane can reach only what the user's own file names.

| Engine | Module and crate | Threading |
| --- | --- | --- |
| PostgreSQL | `postgres.rs` and `postgres/` (`script`, `values`, `schema`), on `tokio-postgres` with TLS through `tokio-postgres-rustls` | A worker task and a connection-driver task on the app's async runtime |
| SQL Server | `sqlserver.rs` and `sqlserver/` (`connect`, `batches`, `capture`, `values`, `schema`), on `tiberius` 0.13 (the app's rustls and its process-default provider; `winauth` on Windows) | A `db-sqlserver` thread running a current-thread runtime |
| SQLite | `sqlite.rs`, on `rusqlite` with `bundled` | A `db-sqlite` thread fed by a command queue |
| MySQL and MariaDB | `mysql.rs` and `mysql/` (`connect`, `script`, `values`, `schema`), on `mysql_async` with TLS on rustls and the `aws-lc-rs` provider | A `db-mysql` thread running a current-thread runtime |

The SQLite, SQL Server, and MySQL threads exist because a result that stopped at the row limit keeps its
cursor or stream open between commands, and that cursor borrows the connection. Every engine owns
its connection behind a command queue, so `run` and `fetch_more` queue their work and return.

Each engine uses its own driver crate rather than one cross-engine layer, because the pane needs
dynamic column types, multiple result sets, server messages (`NOTICE`, `PRINT`, warnings), and
cancel, which each driver exposes differently and no common layer exposes fully. The cost is
installer size: four driver stacks and a bundled SQLite. If that grows to matter, the engines can
become cargo features.

**Records.** A `ConnectionRecord` has `id`, `name`, `engine` (`postgres`, `sqlserver`, `sqlite`,
or `mysql`), `host`, `port`, `database`, `user`, `path` (SQLite's file), `auth` (`password`,
`integrated`, `tokenCommand`, or `none`), `tokenCommand` (an argument list), `savePassword`, `tls`
(`mode`, `caFile`, `trustServerCertificate`), `readOnly`, `agentAccess` (whether `bb db query` may use the connection; written only when true),
`tag` (`none`, `dev`, `test`, or `prod`), and `color`. It holds no secret. A connect validates the record first: it needs an id and
a name; a SQLite record needs a `path`; any other engine needs a `host`, `tokenCommand` needs a
command, and `integrated` applies only to SQL Server. A missing `auth` means `password` for the
server engines and none for SQLite, whatever else the record says. MySQL and MariaDB share the
`mysql` engine; `SessionInfo.serverVersion` tells them apart by the server's version string.

**Sessions.** Each pane has at most one session in `DatabaseState`, so a transaction or temp table
carries across the pane's runs. A session is behind the `Session` trait: `info`, `run`,
`fetch_more`, `drain`, `in_transaction`, `interrupter`, `cell_value`, `schema`, `result_snapshot`,
`switch_database`, and `close`. The engine reports through an event sink and ends every run,
fetch, or drain with `done`. `db_connect` closes any session the pane already had, and `db_disconnect` closes
the pane's session and forgets its runs. `open_session(record, credential, database)` takes the
credential its auth mode resolved to and a database that overrides the record's.

**Credentials.** What a connect authenticates with depends on `auth`:

- `password`: a `Credential::Password` from, in order, the `password` argument of `db_connect`
  (typed), the one typed earlier in this run of the app (kept in memory by connection id), and the
  credential store (3.35) under the target `bashboard:db/<id>`, with the database user as the
  credential's user name. With none of them, the connect fails with exactly
  `bashboard:needs-password`.
- `tokenCommand`: the command runs on every connect and reconnect, since its tokens expire (below).
  Its output is a `Credential::AccessToken` for SQL Server and a `Credential::Password` for
  PostgreSQL and MySQL. MySQL sends it with the cleartext plugin (`mysql_clear_password`), as
  Amazon RDS IAM requires, so a token connect needs TLS and fails under `tls.mode` `disable`.
- `integrated`: no credential; SQL Server on Windows signs in as the Windows account (SSPI).
  Elsewhere the connect fails with "Windows authentication works only on Windows." MySQL refuses
  it ("Windows authentication works only with SQL Server.").
- `none`: no credential, which PostgreSQL and MySQL allow. SQL Server refuses it ("SQL Server needs
  a login: use password, Windows, or token command authentication.").

A password lives in a `Secret`, wiped when dropped, and is removed from any error text a connect
returns (each occurrence becomes `********`). It never goes back to the page, a log,
`connections.json`, or the saved workspace. A password the server rejects fails the connect with
`bashboard:auth-failed: <the engine's connect error>` and the core forgets its in-memory copy, so
the next connect asks; the prefix applies to `password` auth only, and the page answers both
password errors with a prompt (4.33). A rejected login is recognized by the engine's own code:
PostgreSQL ends its connect errors with the SQLSTATE in parentheses (`(28P01)` or `(28000)` mean a
refused login), SQL Server ends them with "(error 18456)", and MySQL refuses a login with error
1045 (`ER_ACCESS_DENIED_ERROR`). A password typed on the Test button
of the connection dialog is remembered like one typed at the prompt.

`db_set_password` stores a password (it refuses an empty one or one over the store's size limit),
forgets any typed copy, and on Linux with no keyring fails with
`credential_store::NEEDS_FILE_PERMISSION` exactly unless called with `allowFile` or
`linux.allowFileCredentials` is on, as forge tokens do. `db_clear_password` forgets the typed copy
and deletes the stored one; the page calls it when a connection is removed or stops saving its
password.

**Token commands.** A `tokenCommand` is an argument list started without a shell (`token.rs`), with
a 30-second timeout and no console window. On Windows a bare program name is looked up on `PATH`
with the extensions `exe`, `cmd`, `bat`, and `com`, since tools such as `az` install as `.cmd`
scripts. The first line of its output, trimmed, is the credential; empty output, output that is not
UTF-8, a non-zero exit, and a timeout are errors. A failure reports its exit code and stderr
trimmed to 400 characters, never stdout, and the output is wiped from memory. The command comes only
from `connections.json`. The connection dialog offers presets (4.33):

| Preset | Command | Sent as |
| --- | --- | --- |
| Azure SQL (Microsoft Entra) | `az account get-access-token --resource https://database.windows.net/ --query accessToken -o tsv` | An access token (SQL Server) |
| Azure Database for PostgreSQL (Microsoft Entra) | the same with `--resource https://ossrdbms-aad.database.windows.net` | The password |
| Amazon RDS IAM (PostgreSQL or MySQL) | `aws rds generate-db-auth-token --hostname <host> --port <port> --username <user> --region <region>` | The password (on MySQL, through the cleartext plugin) |

RDS for SQL Server has no IAM authentication; it uses a password or Active Directory.

**TLS.** `tls.mode` is `disable`, `prefer`, `require`, or `verify`. With no mode, a loopback host
(`localhost`, `::1`, `[::1]`, or `127.*`, the rule `connectionsModel.ts` shares) prefers TLS and
every other host verifies. `trustServerCertificate` turns any mode but `disable` into `require`.

| Mode | PostgreSQL | SQL Server | MySQL |
| --- | --- | --- | --- |
| `disable` | No TLS | No TLS | No TLS |
| `prefer` | Encrypts without checking the certificate when the server offers TLS, else plain | Encrypts without checking the certificate; when that attempt fails before the server answers the login, tries again without TLS | Asks for TLS without checking the certificate, and reconnects plain when the server offers none (never for a token command, which needs TLS) |
| `require` | Encrypts without checking the certificate | The same | The same |
| `verify` | The platform verifier plus every certificate in the PEM file `caFile` names | The OS roots plus every certificate in the file `caFile` names (`.pem` or `.crt`, which may hold several, or one `.der`) | The driver's bundled Mozilla roots, the OS certificate store (read with `rustls-native-certs`), and every certificate in the PEM file `caFile` names; the driver has no hook for the platform verifier |

`require` and `prefer` still check the handshake signatures, so the session key belongs to whoever
holds the certificate. A `caFile` that cannot be read, or holds no PEM certificate, fails a
PostgreSQL or MySQL `verify` connect with the path in the message. Amazon RDS needs `verify` with `caFile`
pointing at Amazon's `global-bundle.pem`, since its CA is not in the OS store. A local SQL Server's
self-signed certificate needs `trustServerCertificate`.

**PostgreSQL.** The user defaults to `postgres` and the database to the user name, as the server
does; the connect times out after 15 seconds and sends the application name `Bashboard`. The
engine splits the script itself, on semicolons outside quotes, quoted identifiers, dollar quotes
(`$tag$`), comments (block comments nest), parentheses, and a `BEGIN ATOMIC ... END` function body,
and runs each statement through the extended protocol, since the simple protocol returns every value
as untyped text and cannot stop a result partway. A statement with result columns is a result
set: it binds a portal inside a transaction (the user's own, or a `BEGIN` the engine adds and
commits when the result ends) and reads it with row counts, so the row limit stops the server and
the portal stays suspended for `db_fetch_more`, with the SQL never rewritten. A statement without
result columns runs and, for `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `COPY`, or `WITH`, sends a "N
rows affected" message. `CALL` is read whole without a portal, since a procedure that commits
cannot run in a transaction block, so it cannot fetch more. `NOTICE` and `WARNING` messages arrive
as `message` events in order. An open cursor holds its transaction open, so a statement that may
write (a data-modifying CTE, `EXPLAIN ANALYZE`, `SELECT ... FOR UPDATE`) reads its first rows and
ends with `more: false` and a message saying it cannot keep its result open.

**SQL Server.** A named instance (`host\instance`) resolves through the SQL Browser (UDP 1434) and
ignores the record's port; the connect times out after 30 seconds, follows one Azure SQL gateway
redirect, and sends the application name `Bashboard`. The core splits a script on lines holding only
`GO` (any case, an optional count, an optional `--` comment), as `sqlcmd` and SSMS do; a `GO` inside
a string, a bracketed name, or a comment stays where it is, and a batch holding only comments is
dropped. Batches run in order on the session, a counted batch (`GO 3`) repeats, and the first error
stops the run. `PRINT` and informational messages become `message` events in order, and a
statement's row count becomes "N rows affected". tiberius reports those, and the transaction
and `USE` changes a script makes, only through `tracing`, so the session thread runs under a
subscriber that keeps them (`capture.rs`).

**MySQL.** The user defaults to `root` and there is no default database, so a record without one
connects to none and a query names its tables with their database or runs `USE` first; the connect
times out after 15 seconds and sends the program name `Bashboard` as a connection attribute
(`program_name`). The engine splits the script itself, on semicolons outside quotes (`'`, `"`, with
backslash escapes), backtick identifiers, and comments (`--` followed by a space, `#`, and block
comments), and honors the mysql client's `DELIMITER` lines: a line `DELIMITER //` makes `//` end
statements until the next `DELIMITER` line, so a procedure or trigger body holding `;` runs as one
statement, and the `DELIMITER` lines are not sent. Each statement runs with the text protocol, which
reads a result row by row, so the row limit stops reading partway. A statement with result columns
is a result set; one without sends "N rows affected" from its OK packet, except that the trailing
OK packet of a `CALL` that returned result sets (always "0 rows affected") is not reported. Once a
statement has been read to its end, whenever the server reports warnings for it (a `SELECT`'s
included), the engine runs `SHOW WARNINGS` and sends a `message` with one line per warning (level,
code, and message). The driver cannot turn multi-statements off, so a boundary the splitter missed
would run two statements as one; the session therefore sends exactly one split statement at a
time. A result that stopped at the limit holds the connection's unread result open, so when it is
not the script's last statement the engine reads it to its end, discarding the rows, before the
next statement runs. `SessionInfo.database` follows the session: a `USE` in a script updates it,
and each run that ends normally reads `SELECT DATABASE()` again.

**Run events.** `db_run` streams these over a `Channel`, each a JSON object with a `type` field
and camelCase keys:

| `type` | Fields | Meaning |
| --- | --- | --- |
| `resultStart` | `resultIndex`, `columns` | A result set begins. Each column has `name`, `typeName` (the declared or engine type, empty for a SQLite expression), `nullable` (null when the engine does not say), and `json` (a declared SQLite `json` or `jsonb` column, a PostgreSQL `json` or `jsonb` column, or a MySQL `JSON` column) |
| `rows` | `resultIndex`, `rows` | Up to 200 rows, sent as they are read so the first rows show at once |
| `resultEnd` | `resultIndex`, `rowCount`, `more` | The result stopped. `rowCount` counts every row read from it so far, across fetches; `more` is set only while its cursor stays open |
| `message` | `text` | Rows affected ("3 rows affected"), notices and `PRINT` text, a timeout notice, the SQL Server cancel notice |
| `error` | `message`, `code`, `offset` | The script stopped on an error. `code` is the engine's name for it (`SQLITE_CONSTRAINT`, a PostgreSQL SQLSTATE such as `23505`, a SQL Server or MySQL error number); `offset` is null unless the error has a position |
| `done` | `elapsedMs`, `inTransaction`, `cancelled` | The run or fetch ended; always last |

`src/databaseModel.ts` mirrors them, so a field renamed in `types.rs` is a breaking change there.

**Scripts.** SQLite splits a script into statements itself, and sends "N rows affected" for one
that changes rows; the other engines split as above. Result sets are numbered from 0 in order across the whole script (across batches on SQL Server).
The script stops at its first error, which is streamed, and then `done` arrives.

**The row limit is applied at fetch time.** The page passes `database.rowLimit` as `limit` with
each run and fetch; the core reads that many rows from a result set and then one more to learn
whether any remain, and never rewrites the SQL, since adding `TOP` or `LIMIT` breaks on CTEs,
multi-statement scripts, `ORDER BY` placement, and dialect differences, while stopping the read
works the same on every engine. When rows remain and the result is the script's
last statement (on SQL Server, the last result of the last batch round), its cursor stays open,
`resultEnd` has `more: true`, and `db_fetch_more` reads up to `limit` further rows from it. Only the
last statement's cursor can stay open, since the next statement would use the same connection while
the cursor waits; a result that hits the limit with statements after it ends with `more: false` and
a message saying only a script's last result can fetch more. An open cursor closes when any other
command reaches the session (the next run, a disconnect), when its result ends, or after 10 idle
minutes. A fetch on a closed cursor answers with an `error` ("Result N is no longer open; run the
query again.") and `done`. Fetch all is `db_fetch_more` with `limit` set to `database.maxRows`
minus the rows already read.

**One open run per pane.** Starting a run drops the pane's earlier runs, so `db_fetch_more` on an
older run id fails with "That result is no longer available." The session keeps the current run's
rows, up to `database.maxRows` per result set (rows past it still stream), for the cell viewer
(`db_cell`) and export; the next run clears them.

**Values.** Each cell is one of `null`, a boolean, a number, a string, or a cut value
`{ cut, fullLength, binary }`:

- An integer is a number only when its magnitude is at most 2^53, else its decimal string. A real
  is a number when finite, else the string `NaN`, `Infinity`, or `-Infinity`.
- Text over 64 KiB is cut at a character boundary, with `fullLength` in characters. A blob is
  always a cut value: the hex of its first 256 bytes, `binary: true`, and `fullLength` in bytes.
  Text is decoded as UTF-8, lossily.
- The session keeps each cut text and each blob over 256 bytes whole, so `db_cell` returns its
  `{ text, binary }` for the cell viewer, a blob as hex. For any other kept cell, `db_cell` returns
  its value as text, or `text: null` for SQL NULL, and fails ("That value is no longer kept") for
  a cell outside the kept rows.

Each engine maps its own types onto those:

| | PostgreSQL | SQL Server | MySQL |
| --- | --- | --- | --- |
| Booleans | `bool` | `bit` | No boolean type: `BOOL` and `TINYINT(1)` are numbers |
| Past 2^53 or exact decimals | `int8`, `xid8`, `numeric`, and `money` as strings with every digit | `bigint` as a string; `decimal` and `numeric` as strings with every digit of their scale | `BIGINT` and `BIGINT UNSIGNED` past 2^53 as strings; `DECIMAL` as a string with every digit; `FLOAT` and `DOUBLE` as numbers |
| `money` | A string, full precision | `money` and `smallmoney` as a string with four places, but tiberius decodes them as a double, so values past about 900 billion lose their last digits; cast to `decimal` in the query to keep them | No money type |
| Dates and times | ISO 8601; `timestamptz` in UTC with a `Z` | ISO 8601; `datetimeoffset` as its own local time with the offset; `datetime` to milliseconds | `DATE`, `DATETIME`, `TIMESTAMP`, and `TIME` in ISO 8601; a zero or partly zero date stays the server's text, `0000-00-00` for a `DATE` and `0000-00-00 00:00:00` for a `DATETIME` or `TIMESTAMP` |
| Identifiers | `uuid` lowercase | `uniqueidentifier` uppercase | No identifier type; text |
| JSON | `json` and `jsonb` as text, the column marked `json` | no JSON type; text | `JSON` as text, the column marked `json` |
| Binary | `bytea` as a cut binary | `binary` and `varbinary` as a cut binary | `BINARY`, `VARBINARY`, `BLOB`, `BIT`, and spatial types as a cut binary, told from text by the column's binary character set (63), so `TEXT` is text |
| Everything else | Arrays, ranges, composites, and enums as text; a type without a decoder shows as text when its bytes are text, else as `\x` hex | `xml` as text | `ENUM`, `SET`, and `YEAR` as text |

**Read-only.** `readOnly` opens a SQLite file with `SQLITE_OPEN_READ_ONLY`, so the database
refuses writes, and `SessionInfo.readOnlyEnforced` is true. PostgreSQL runs `SET
default_transaction_read_only = on` at connect, which stops accidental writes but which a query can
turn off, so `readOnlyEnforced` is false. MySQL runs `SET SESSION TRANSACTION READ ONLY` at
connect, which a query can likewise turn off, so `readOnlyEnforced` is false there too. SQL Server
has no session read-only mode and enforces
nothing (`readOnlyEnforced` is false); there `readOnly` makes the page confirm every write (4.33).
Otherwise a SQLite file opens read-write without `SQLITE_OPEN_CREATE`, so a mistyped path fails with
"The database file ... does not exist" and creates no empty file.

**Errors.** The `offset` of an `error` is in UTF-16 code units into the submitted script, the
indexing a JavaScript string and CodeMirror use. SQLite maps the byte offset it reports for a
statement that failed to prepare within the unprepared remainder of the script; an error while
stepping a statement has none. PostgreSQL maps the server's 1-based character `position` within the
failing statement to the script. SQL Server maps the server's line number within the batch to the
start of that line in the whole script, and gives none for an error raised inside a procedure.
MySQL reports a syntax error as "near '...' at line N", with N counted within the failing
statement; the engine maps that line, and the quoted text's place on it when found, back into the
script. An interrupt is not an error: the run ends with `done` and `cancelled: true`.

**Cancel and timeout.** `db_cancel(runId)` calls the session's interrupter, which acts only while
a run or fetch is in flight, so a late cancel never lands on the next run; an unknown run id does
nothing. The engines stop differently:

- SQLite interrupts the statement.
- PostgreSQL sends a cancel request through a second connection (with the same TLS), then closes
  the connection if the run has not stopped within 5 seconds, so a busy server or a proxy that
  drops cancels still frees the pane. The session reports itself dropped and the next run
  reconnects.
- MySQL sends `KILL QUERY <connection id>` through a second connection made with the options the
  session itself connected with (so the same TLS, including a plain fallback, and the same
  credential). A 5-second timer starts together with the kill; if the run has not stopped by then,
  the connection is closed, the session reports itself dropped, and the next run reconnects, as
  PostgreSQL does.
- SQL Server has no way to cancel, since tiberius's attention packet (`cancel_query`) needs the
  client that a running query's stream borrows, and a stream dropped mid-result leaves the
  connection unusable. Cancel closes the connection (the server rolls back an open transaction),
  the session reports itself dropped, and the commands send a `message` before `done`: "SQL
  Server has no way to stop a running query, so cancelling closed the connection: its temp
  tables, SET options, and any open transaction are gone. The next run reconnects." A timeout
  does the same. Since that notice reports the lost transaction, the session clears its
  transaction flag, and the next run reconnects without a second error.

With `database.queryTimeoutSeconds` above 0, each run and fetch is watched by a timer thread: when
`done` has not arrived in time it sends the message "The query timed out after N seconds
(database.queryTimeoutSeconds)." and interrupts, and the run ends cancelled. The message and the
events share a lock, so the message always comes before `done`.

**Transactions.** `done` and `SessionInfo` report whether a transaction is open: SQLite's
autocommit flag, SQL Server's `@@TRANCOUNT` read after each run, MySQL's
`SERVER_STATUS_IN_TRANS` flag from the server status of the last packet, and for PostgreSQL a probe that
compares `now()` with `statement_timestamp()`, which differ inside a transaction block (an aborted
block counts). The `BEGIN` the engine adds around a PostgreSQL cursor does not count.

**Reconnect.** A session that fails (its queue is closed, its connection is lost, or a cancel closed
it) is marked dropped, and `run` and `fetch_more` return an error synchronously. The next run
reopens it once with the pane's record, database, and credentials before running: a typed or saved
password is reused, and a token command runs again. If the failed session had a transaction open,
the run reports that error instead ("... its uncommitted work is gone. The next run reconnects.")
since the work is lost, and the run after it reconnects. If the reopen fails ("Could not reconnect:
..."), or the run fails again, that error is returned.

**Switching database.** `db_use_database(paneId, name)` moves a pane to another database on the
same server. PostgreSQL serves one database per connection, so it reconnects with the name as the
override and drops the pane's runs; it refuses while a transaction is open ("Commit or roll back
the open transaction before changing the database."). SQL Server runs `USE [name]` and MySQL
``USE `name` `` on the open session, so temp tables and settings stay. When the `USE` fails and no
transaction is open (the session is gone, as after a cancel), the pane reopens into the database
instead, and a reopen that fails too reports the `USE` error; with a transaction open the `USE`
error is returned as it is. SQLite has nothing to switch to.

**Schema.** `db_schema(connectionId, database, path)` returns the children of one tree node, `[]`
for the root. A `SchemaNode` has `name`, `kind` (`database`, `schema`, `folder`, `table`, `view`,
`matview`, `function`, `procedure`, `column`, or `index`), `path` (the names from the root to the
node, which is what `db_schema` takes to list its children), `expandable`, `detail` (a column's type
or an index's columns), `primaryKey`, and `nullable`. It runs on a metadata session, never the
pane's, so a long query never blocks browsing: one per (connection id, database), shared by every
pane on that connection (on MySQL, one per connection, since its paths name the database and the
key leaves it out), opened on demand with the same credential resolution as a connect (minus a
typed password, so a password connection needs one saved or typed earlier this run, and a token
command runs again), closed after 5 idle minutes by a sweep, replaced once when a kept session fails,
and dropped as soon as `connections://changed` alters or removes its record. Each engine reads
its own catalog, and a catalog query the server refuses degrades that level to empty rather than
failing the tree:

| Engine | Levels |
| --- | --- |
| PostgreSQL (`pg_catalog`) | `[]` lists the databases that allow connections and are not templates; a database lists its schemas, hiding `pg_toast` and the temporary ones; a schema lists the folders Tables, Views, Materialized views, and Functions; a table expands to columns (type from `format_type`, nullability, primary key) and an Indexes folder. A session serves one database, so a path into another is refused and the commands open a metadata session per database |
| SQL Server (`sys`) | `[]` lists the databases the login can access; a database lists schemas that hold objects; a schema lists Tables, Views, and Procedures; a table or view expands to columns (type with length or precision, nullability, primary key) and an Indexes folder. The session's own database is read without a database prefix, the only form Azure SQL Database accepts |
| MySQL (`information_schema`) | Its databases are its schemas, so `[]` lists the databases, hiding `information_schema`, `performance_schema`, `mysql`, and `sys`; a database lists Tables, Views, Procedures, and Functions; a table expands to columns (`COLUMN_TYPE`, nullability, primary key) and an Indexes folder, where an index shows its columns in order, and a view expands to its columns only; procedures and functions are leaves. Every level filters `information_schema` by the database in its path, so the session's own database does not limit what it can read |
| SQLite | `[]` lists the folders Tables, Views, and Indexes, then one `database` node per attached database holding the same folders; a table or view expands to columns (type, nullability, primary key); an index shows its columns as its detail |

A path begins with the database for the server engines and holds a folder segment before each
object (`[db, schema, "Tables", t]`; SQLite `["Tables", t]` or `[attached, "Tables", t]`), so it is
not a SQL name.

**Export.** `db_export(runId, resultIndex, format, toFile, table?)` formats the kept rows of a result
of the pane's last run (every cut value whole, up to `database.maxRows` rows; rows not fetched yet
are not in it) as `csv`, `json`, `markdown`, or `insert`, and returns `{ text, path, rows }`.
Without `toFile` it returns `text` for the clipboard. With it, the core shows a native save dialog
(default name `result.<ext>`, a filter for the format and one for all files), writes the file
there, and returns its `path`, or `path: null` when the dialog was cancelled.

- CSV has a header row, CRLF line breaks, and quotes a field holding a comma, a quote, or a line
  break. An empty string is quoted and NULL is bare, so an importer can tell them apart. Binary is
  `0x` hex.
- JSON is an array of objects keyed as the pane's JSON view keys them (an empty column name becomes
  `columnN`, a repeat gets `_2`, `_3`). Numbers are numbers; big integers and decimals are strings,
  a JSON column embeds when it parses, and binary is a `0x` hex string.
- Markdown is a table with `|` escaped, line breaks as `<br>`, and NULL as `NULL`.
- SQL `INSERT` is one `INSERT INTO t (columns) VALUES (...);` per row, identifiers quoted for the
  engine, strings with doubled quotes (SQL Server prefixes a non-ASCII string with `N`), booleans
  as `TRUE` and `FALSE` on PostgreSQL and MySQL and `1` and `0` on SQLite and SQL Server, binary
  as `'\x..'::bytea` (PostgreSQL), `0x..` (SQL Server), or `X'..'` (SQLite and MySQL), and NULL. `table` names the target, split on `.` with each
  part quoted; `result` when absent.

`db_export_all(runId, resultIndex, format, table?, onProgress) -> { path, rows, cancelled }`
exports a whole result set past `database.maxRows`, and applies only while the result's cursor is
open (`resultEnd.more`, so only a script's last result); a closed cursor has nothing more to read,
and `db_export` already covers it. The core shows the save dialog as `db_export` does
(`path: null` when cancelled), writes the kept rows, then calls the session's `drain`, which continues the
open cursor to its end and hands each row over as whole values (no 64 KiB or 256-byte cut), and the
streaming formatter writes each row straight to the file, so nothing is re-run: a query with side
effects runs once, and the export sees the grid's transaction. No `database.maxRows` cap applies,
and the drained rows are neither kept nor sent as `rows` events. `onProgress` is a `Channel` that
receives `{ rows }`, the count written so far, at most every 250 ms. The file is written as
`<name>.partial` beside the target and renamed over it on success; on cancel or error it is
deleted. A write error (such as a full disk) stops the drain and is reported as an `error`. A
closed or unknown cursor answers as `db_fetch_more` does ("Result N is no longer open; run the
query again."). A result that has read past `database.maxRows` (Fetch more streams rows past
it without keeping them) is refused with "Rows past database.maxRows were not kept; run the query
again to save all rows.", since those rows cannot be read again. `database.queryTimeoutSeconds`
does not apply to a drain. `db_cancel(runId)` stops the drain engine by engine as under Cancel above (on SQL
Server it closes the connection), and the command returns `cancelled: true`. The cursor is closed
at the end in every case, so the result reports no more rows afterward.

**Connection strings.** `conn_string.rs` turns a string into a `ConnectionRecord` and an optional
password, with no Tauri and no I/O, so a string from a config file, a teammate, or an agent maps to
fields the same way every time. `parse(input, engine_hint)` reads four grammars:

- SqlClient keyword strings (SQL Server): `Server`, `Data Source`, or `Address` (a `tcp:` prefix and
  a `,port` suffix are removed, and `host\instance` stays in the host), `Database` or `Initial
  Catalog`, `User Id` or `UID`, `Password` or `PWD`, `Integrated Security` or `Trusted_Connection`
  (`auth` `integrated`), `Encrypt` (true, yes, mandatory, and strict give TLS `verify`; false, no,
  and optional give `prefer`, since SqlClient still encrypts when the server insists),
  `TrustServerCertificate`, and `Authentication` (`Active Directory Default` and `Active Directory
  Interactive` give the Azure SQL token command of the presets above; `SqlPassword` is `password`).
- Npgsql keyword strings (PostgreSQL): `Host` or `Server`, `Port`, `Database`, `Username` or
  `User Id`, `Password`, `SSL Mode` (`Disable`, `Allow`, and `None` give `disable`; `Prefer`;
  `Require`; `VerifyCA`, `VerifyFull`, and `VerifyIdentity` give `verify`), `Trust Server
  Certificate`, and `Root Certificate` (the CA file).
- MySQL keyword strings: `Server`, `Host`, `Data Source`, or `Address`, `Port`, `Database` or
  `Initial Catalog`, `User Id`, `UID`, `Username`, or `User`, `Password` or `PWD`, and `SslMode`
  (the Npgsql modes plus `Disabled`, `Preferred`, and `Required`). Every one of these is also read
  by another driver, so only an `engine_hint` of `mysql` reads a string as MySQL.
- URLs: `postgres://`, `postgresql://`, and `mysql://` with user, password, host (a bracketed IPv6
  address works), port, database, and `sslmode`; the last `@` ends the user info, so a raw `@` in a
  password still parses, and user, password, host, database, and query values are percent-decoded.

Keyword strings follow the ADO.NET rules: keywords without case or spaces, values trimmed, and a
value quoted with `'` or `"` may hold `;`, with a doubled quote standing for one. Keywords only one
driver knows settle the engine (`Host`, `Port`, `Username`, `SSL Mode`, and `Root Certificate` for
Npgsql; `Data Source`, `Address`, `Initial Catalog`, `UID`, `PWD`, `Integrated Security`,
`Trusted_Connection`, `Encrypt`, and `Authentication` for SqlClient). A string both could read
(`Server=...;Database=...;User Id=...`) takes `engine_hint`, and the result is marked
`engine_guessed`; with no hint it fails, saying to pass `--engine`, and a string that mixes the two
drivers' keywords fails. A MySQL hint settles any keyword string, marked `engine_guessed` as well. Any other keyword or URL query parameter is skipped and listed in
`ignored` by name, never with its value, so a pooling or timeout setting does not fail the parse.
The record gets a fresh version 4 UUID, the name of its database (else its host), `auth` `password`
unless the string says otherwise, and a TLS mode from the string, else `prefer` for a loopback host
and `verify` for any other (the rule of the TLS paragraph above). `apply_tag` sets a tag and starts
a `prod` record read-only. `from_fields` builds a record from separate fields the same way, or for
SQLite from a path only, named after the file.

A password comes back only as a `Secret`. Error messages name keywords and never values, since an
unquoted `;` or `/` in a password can shift any value into any slot.

**Proposals.** A proposal is a connection the core holds while the page asks the user about it:
`bb db add`, `bb db import`, and the pane's Import from repo make them (`commands/proposals.rs`, in
the managed `Proposals` state beside `DatabaseState`). Each is an entry `proposal-N` holding the
draft record (with a fresh id), the password the string or file carried as an `Arc<Secret>`, the
`ignored` keywords, the `source`, and whether the engine was guessed. The page receives a
`ProposalView`, `{ proposalId, draft, passwordFound, ignored, source?, engineGuessed }`, which has
no password field. `register_proposals` creates a waiter for each proposal before it emits one
`db://proposal` event, `{ proposals, bulk }`, so no settle can arrive with nobody waiting; `bulk`
is true for an import, which the page shows as a list (4.33). Three commands drive a proposal:

- `db_proposal_settle(proposalId, connectionId | null, name | null, savePassword, allowFile?)` ends
  it. A null `connectionId` cancels: the password is dropped, along with any copy attached for
  Test. An id means the page saved the connection under that id and `name` (else the draft's name).
  The core stores the password first: with `savePassword` in the credential store under
  `bashboard:db/<connectionId>` (the draft's user, else a placeholder user name), and otherwise in
  the typed passwords `DatabaseState` keeps for the session, so a connect does not ask. Only then
  does it remove the proposal and wake `bb`. A store that fails, including the Linux file fallback's
  `NEEDS_FILE_PERMISSION` (as `db_set_password`), leaves the proposal open so the page can ask and
  call again with `allowFile`. A proposal already settled or swept answers "That proposed
  connection is no longer open."
- `db_proposal_attach(proposalId, connectionId?)` remembers the proposal's password for the
  session under `connectionId` (the saved connection the dialog updates), else under the draft's
  id, so the dialog's Test can connect before Save. A proposal with no password does nothing. The
  attached ids are tracked so a cancel, a settle under another id, and the idle sweep forget
  exactly the copies the proposal added and never a password the user typed since.
- `db_proposals_pending() -> Proposal[]` returns the open proposals, oldest first, for a page that
  loaded after their event.

A proposal idle for 10 minutes (a read, attach, or settle attempt counts as activity) is cancelled
by the same one-minute sweep that closes idle metadata sessions: its waiter is woken, its password
is wiped, and its attached copies are forgotten.

**Repo scan.** `repo_scan.rs` finds connection strings in a folder with filesystem reads only. It
walks down to 8 levels, in name order, skipping `node_modules`, `bin`, `obj`, and `.git`, not
following symlinks, and stopping after 50,000 directory entries so a vendored tree cannot stall the
pane; a file over 1 MiB is not read. It reads:

- `appsettings.json` and `appsettings.<Environment>.json` (JSON with comments and a byte order
  mark allowed): every string under `ConnectionStrings`, nested objects joined as `A:B`.
- `.env` and `.env.<name>`: `DATABASE_URL` and keys ending `_DATABASE_URL` or
  `_CONNECTION_STRING`, with an `export ` prefix, quotes, and a trailing ` #` comment handled.
- .NET user secrets: a `.csproj`'s `UserSecretsId` names
  `%APPDATA%\Microsoft\UserSecrets\<id>\secrets.json` (`~/.microsoft/usersecrets/<id>/secrets.json`
  elsewhere; an id holding a path separator or `:` is refused), whose `ConnectionStrings:<name>`
  keys are read the same way. They come after the repo's own files.

A `.csproj` names its folder's project (its file name) and the engine hint for strings in that
folder and below: `Npgsql` gives PostgreSQL; `Microsoft.Data.SqlClient`, `System.Data.SqlClient`, or
`Microsoft.EntityFrameworkCore.SqlServer` gives SQL Server; both or neither gives none. A file with
no project above it is named for its folder. Each string that parses (`conn_string`, with the hint)
is a `Candidate` named `<project> <key>`, with a `source` (the root-relative path with `/`
separators, or `user secrets (<project>)`) and a tag from the environment in the file name: any
dot-separated segment of `development`, `dev`, or `local` gives `dev`; `test`, `testing`,
`staging`, `stage`, or `qa` gives `test`; `production` or `prod` gives `prod`; the plain
`appsettings.json` and `.env` give `none`, and user secrets give `dev`. A string that does not
parse, including an ambiguous one with no hint, is dropped without its text. The scan logs and
formats no value.

`db_import_scan(root, register) -> Proposal[]` runs the scan on a blocking thread, with environment
variables in `root` expanded. With `register`, each candidate becomes a proposal held with its
password, but no `db://proposal` event is emitted, since the caller asked and has the answer.
Without it nothing is held: each view has an empty `proposalId`, `passwordFound` still says whether
the file held a password, and the password is wiped at once.

`db_propose_string(input, engine) -> Proposal` parses a connection string typed into the
connection dialog and holds it as a proposal with no source, with `engine` deciding a keyword
string both drivers could read. It emits no event, and it rejects with the parser's message, which
names keywords and never values.

**Agent queries.** `bb db query` runs one script on a connection the user marked `agentAccess`
(`commands/agent_query.rs`). `find_connection` finds the record as **Finding the connection**
below describes, with the keyword search limited to records with `agentAccess`; an id or name still
finds any record, and one with `agentAccess` off fails ("Agent access is off for ..."). The script then goes through
`refusal` before anything connects, and runs on a session of its own: a pane id `agent:N`, the
record forced to `readOnly`, credentials resolved as for a pane (a saved or typed password, a token
command, `integrated`), and closed when the run ends. A password the core does not hold is an
error, not a prompt ("... needs a password the app does not hold. Connect to it once in a Database
pane, or save its password in the connection dialog."), and a rejected one says the server refused
it. The row limit is `database.rowLimit`, which `--limit` can lower but not raise, applied to
`maxRows` as well, and `database.queryTimeoutSeconds` applies. The core reads the run's events to
`done`, formats each kept result set with the export code (the Export paragraph above) as `csv`,
`json`, or `md`, joins the results with a blank line, and appends the run's messages and any error
(`Error: ...`) as text. The answer is `{ output, truncated, failed }`: `truncated` when a result
stopped at the limit with rows left, `failed` when the engine reported an error, which `bb` turns
into a nonzero exit.

Only SQLite's read-only is enforced by the engine (**Read-only**, above), so on the other engines
the refusal is the guard:

- `classify.rs`, a port of `writeClassifier.ts` and the splitting in `sqlDialect.ts` with offsets
  in bytes, classifies the statements of the script as the page does (the write confirmations of
  4.33). Any statement that writes refuses the script ("Agents can only read: this script has a
  statement that writes."). That includes a data-modifying CTE (`WITH x AS (DELETE ...) SELECT
  ...`), whose body's keyword counts, `SELECT ... INTO`, and on MySQL a `SET` or `START` that can
  lift read-only mode.
- A PostgreSQL script is also refused when a statement's first keyword is `SET`, `RESET`, `BEGIN`,
  `START`, `COMMIT`, `ROLLBACK`, `END`, `DO`, or `CALL`, since those can leave the read-only
  transaction the session starts in or run code the classifier cannot read; when the text contains
  `set_config`; and when it contains a Unicode-escaped name or string (`U&"..."` or `U&'...'`),
  which can spell `set_config` or any other name past the text match. PostgreSQL allows no space
  between `U&` and the quote, so the plain match finds every one.
- A MySQL script is also refused when a statement's first keyword is `SET`, `START`, `BEGIN`,
  `COMMIT`, `ROLLBACK`, `CALL`, `PREPARE`, or `EXECUTE`, since `SET SESSION TRANSACTION READ WRITE`
  and `START TRANSACTION READ WRITE` lift the session's read-only mode and the others end the
  transaction or run code the classifier cannot read.

The classifier misses a write hidden in a function call or in dynamic SQL (4.33), so a login with
only read rights is the real guarantee on PostgreSQL, MySQL, and SQL Server; the connection dialog
says so beside the agent access box.

**Query history.** `history.rs` keeps what ran on each connection, so a query can be found and run
again after the editor has moved on. It is stored as JSON Lines, oldest first, in
`query-history/<connectionId>.jsonl` in the config folder beside `queries/` (3.7; debug builds use
the `dev` subfolder), created readable by the user only. The newest 500 entries are kept: a run
appends one line, and once the file passes 600 lines it is rewritten to 500. An entry whose trimmed
SQL equals the newest entry's replaces it, so running the same text again does not fill the list,
and blank SQL is never recorded. An entry holds:

| Field | Holds |
| --- | --- |
| `at` | The run's start, in epoch milliseconds |
| `source` | `pane` or `agent` |
| `sql` | The text that was run |
| `database` | The database the session was on, when it had one |
| `rows` | The rows of every result set, summed, with fetch-mores included; absent when the run returned no result set |
| `error` | The first error, cut to 300 characters |
| `elapsedMs` | The run's time |
| `cancelled` | Whether the user cancelled it |

A pane run and a `bb db query` run (source `agent`) each write one entry when they end, including
a run the engine failed, a run the write classifier or the agent refusal turned away, and a connect
that failed. Fetch more adds no entry. Nothing is recorded for a connection id that is not in
`connections.json`, and a `bb db query` on a connection with agent access off is refused before any
entry is made. The write happens on a thread of its own, so a run never waits on the disk, and a
failed write is logged and leaves the run alone. A line that does not parse is skipped on read.
Removing a connection from `connections.json` deletes its history file, whether the page saves the
file (`connections_save`, 3.7) or a hand edit does (the watcher's `connections://changed`).

**The `/db` route.** `bb db` posts to `POST /db` on the hook receiver (3.3), handled by
`db_route.rs`. It is admitted like `/ci` (the per-launch token and a live pane header; a bad token
is a 403 and an unknown pane a 404) and answered from a thread of its own, since `add` and `import`
wait for the user and `query` waits on a server. Its body cap is 1 MiB where `/ci`'s is 64 KiB,
since a script can be long; a larger body is a 413. A request is a JSON object with an `op` of
`add`, `import`, `list`, or `query`, camelCase fields, and no unknown fields. A bad request or a
refused query is a 400 and an unreadable `connections.json` a 500, each `{ error }`; no error
repeats request text (serde's own messages can quote a value, so only this route's field names
appear), and no answer carries a password.

| `op` | Request | Answer |
| --- | --- | --- |
| `add` | `cwd`; exactly one of `connectionString` and `fields` (`host`, `port`, `database`, `user`, `path`); `password` only with `fields`; `engine` (`postgres`, `sqlserver`, or `mysql`); `name`; `tag` (`dev`, `test`, `prod`); `savePassword`; `wait` | `{ saved: { id, name } }`, `{ cancelled: true }`, or with no `wait` `{ opened: true }` |
| `import` | `cwd`; `path`; `list`; `wait` | with `list`, or when the scan finds nothing, `{ candidates: [{ name, engine, host?, database?, source, tag, passwordFound }] }`; else as `add` |
| `list` | none | `{ connections: [{ id, name, engine, tag }] }`, those with `agentAccess` |
| `query` | `connection`; `sql`; `format` (`json`, `csv`, `md`); `limit`; `cwd` (absent from an older `bb`) | `{ output, truncated, failed }`; every runner error is a 400 |
| `open` | `cwd`; `connection`; `sql`; `run`; `collapsed`; `tab` | `{ opened: { id, name, tag } }`, at once; a refusal is a 400 |

For `open`, the record is found as **Finding the connection** describes, over every saved record,
and the core emits `cli://command` (app.md 3.13) with the `/db` request's calling pty and a
`database` action, `{ connectionId, sql?, run }`, which the page opens as `bb db open`'s pane
(4.33). No result reaches `bb`, so the record needs no `agentAccess`. `run` needs `sql`, and goes
through the agent refusal above with the write classifier applied on SQLite as well, since the
pane, unlike the agent's session, does not open SQLite read-only, so an agent cannot write through
the user's pane; SQL without
`run` only fills the editor, where the pane's write confirmations apply when the user runs it.

**Finding the connection.** `resolve.rs` turns `query`'s and `open`'s `connection` into one saved
record. The record whose id it is wins, then the one named exactly it (several fail, listing their
ids), then the one named it ignoring case. Anything else is keywords, split on spaces and commas,
with filler (`the`, `db`, `database`, `in`, ...) dropped unless nothing else is left. Each keyword
must match the record: its tag, through synonyms (`dev`, `development`, `local`, `localhost`;
`test`, `testing`, `qa`, `uat`, `staging`, `stage`, `stg`; `prod`, `production`, `prd`, `live`),
scores 8; a whole word of its name 6, part of its name 4; its database or its SQLite file name
(never the folders, whose user and project names would match nearly anything) 3; its host 2. The
repo of `cwd` is scanned as `import` scans it, only once keywords are in play, and a candidate
pointing at the record (the page's duplicate rule, `matchSaved`: engine, host ignoring case, port
with the engine's default, database, and user, or the same SQLite file) lends its tag and its
source, key, and project (score 2) to the record. Of several matches, those the repo points at are
kept when there are any, then those with the highest total; one left wins, and several fail listing
up to eight (name, id, engine, tag, database, and "in this repo"). No match fails saying so, adding
that the repo holds a matching connection string that is not saved, and that `bb db import` offers
it, when one is. No error repeats the argument.

For `add`, a connection string goes through `conn_string::parse` with `engine` as the hint. Fields
build a record without one: a `path` makes a SQLite connection (the path resolved against `cwd`,
and neither `engine` nor `password` accepted); anything else is a server connection whose engine
is `engine`, or PostgreSQL when none is given, in which case the proposal is marked
`engineGuessed` so the dialog says so. A password beside a connection string is refused, since it
belongs inside the string. `name` replaces the parsed name and `savePassword` sets the draft's
`savePassword`. The proposal is registered (`bulk` false) and, with `wait`, the request answers
when the page settles it.

For `import`, the folder is `path` from `cwd` (else `cwd`), widened to its git repository's root;
a folder outside any repository is scanned as it is, bounded by the scan's entry cap. An empty
scan opens nothing and answers an empty `candidates` list, whatever `list` and `wait` say. Without
`list`, the candidates are registered as one bulk proposal (the dialog's list, 4.33). With
`wait`, the request answers on the first candidate saved, without waiting for the rest, and
answers `cancelled` once every candidate is cancelled, as when the list closes or the idle sweep
runs. Candidates not saved are settled as cancelled when the list closes.

**Commands.** `container_db_env(id)` (3.10) supplies the user and database a discovered container
prefills; the commands below never read container state.

| Command | Does |
| --- | --- |
| `db_connect(paneId, connectionId, password?, database?) -> SessionInfo` | Opens the pane's session. `database` overrides the record's. `SessionInfo` is `serverVersion` ("PostgreSQL", "SQL Server", "Azure SQL", "MySQL", "MariaDB", or "SQLite" and the server's version), `database` (`main` for SQLite), `readOnlyEnforced`, `inTransaction`, and `databases` (whether the engine has a database list to pick from: PostgreSQL, SQL Server, and MySQL) |
| `db_disconnect(paneId)` | Closes the pane's session and drops its runs |
| `db_run(paneId, sql, limit, onEvent) -> runId` | Starts a run; its events arrive on the channel. `limit` is at least 1 |
| `db_cancel(runId)` | Interrupts the run (per engine, above) |
| `db_fetch_more(runId, resultIndex, limit)` | Continues a result whose cursor is open; its events arrive on the run's original channel |
| `db_cell(paneId, resultIndex, row, col) -> { text, binary }` | The whole value of a cell of the pane's last run |
| `db_schema(connectionId, database, path) -> SchemaNode[]` | One level of the schema tree |
| `db_export(runId, resultIndex, format, toFile, table?) -> { text, path, rows }` | The kept result as text, or written to a file the save dialog chose |
| `db_export_all(runId, resultIndex, format, table?, onProgress) -> { path, rows, cancelled }` | The kept rows, then the rest of a result whose cursor is open, drained to a file the save dialog chose; progress arrives on `onProgress` (above) |
| `db_use_database(paneId, name)` | Switches the pane's database (above) |
| `db_history(connectionId) -> HistoryEntry[]` | The connection's query history, newest first (above) |
| `db_history_clear(connectionId)` | Deletes the connection's history file; a missing one is not an error |
| `db_set_password(connectionId, password, allowFile?)`, `db_clear_password(connectionId)` | The credential store, as above |
| `db_pick_file(current?, any?) -> path or null` | The native file picker, filtered to `db`, `sqlite`, `sqlite3`, and `db3` files unless `any` is true (a CA file), with an All files filter, starting in the folder of `current` when it has one; null when cancelled |
| `db_proposal_settle(proposalId, connectionId, name, savePassword, allowFile?)` | Ends a proposal as saved or cancelled (above) |
| `db_proposal_attach(proposalId, connectionId?)` | Remembers a proposal's password for the session, for Test |
| `db_proposals_pending() -> Proposal[]` | The open proposals, oldest first |
| `db_import_scan(root, register) -> Proposal[]` | The repo scan, with or without holding each candidate (above) |
| `db_propose_string(input, engine) -> Proposal` | A connection string typed into the dialog, held as a proposal (above) |

`connections_load`, `connections_save`, `query_save`, `query_load`, and `query_delete` are the
workspace commands for the connections file and query pads (3.7).

## 4.33 Database pane (`src/databasePane.ts`)

The pane is `databasePane.ts`, with the editor in `queryEditor.ts` (keys in
`queryEditorModel.ts`), the grid in `resultGrid.ts` (virtualization, selection, and sort in
`resultGridModel.ts`), the cell viewer in `cellViewer.ts`, the row viewer in `rowViewer.ts` (pure parts in
`rowViewerModel.ts`), the query history popover in `queryHistoryList.ts` (pure parts in
`queryHistoryModel.ts`), the schema tree in `schemaTree.ts` (pure
parts in `schemaTreeModel.ts`) inside `databaseSidebar.ts`, the toolbar's database picker in
`databasePicker.ts`, the connection popup in `connectionDialog.ts` (token presets in
`connectionPresets.ts`), the password prompt in `passwordPrompt.ts`, the write confirmation in
`writeConfirmDialog.ts`, the shared connection list in `connectionsStore.ts` (shape, parsing, and
validation in `connectionsModel.ts`), the core calls in `databaseApi.ts`, and the pure parts in
`databaseModel.ts` (run state, result shaping), `databasePaneModel.ts`, `sqlDialect.ts`
(quoting, statement and `GO` splitting), and `writeClassifier.ts`. Connecting with the prompt is
`databasePaneConnect.ts`, the Export menu `databasePaneExport.ts`, the row filter box
`databasePaneFilter.ts`, and discovery's drafts
`databaseDiscovery.ts`. A connection proposed from outside the pane is handled by
`connectionProposal.ts` (pure parts in `connectionProposalModel.ts`), and the repo candidate list
is `repoImportDialog.ts` (pure parts in `repoImportModel.ts`). A Database pane has no folder.

**Opening.** The `openDatabase` action (no default key), the kind menu, and the Launch menu (key
`d`, 4.6) open one. It is not a singleton: each pane holds its own connection, editor text, and
results, so two connections sit side by side, and opening one always makes a new pane, as a split
of the focused pane (or beside the pane that offered Open in Database). Discovery opens one on a
connection too (below).

**Toolbar.** **Tree**, which shows or hides the schema tree, a connection picker, a database picker
(PostgreSQL, SQL Server, and MySQL, while connected), **New**, **Import from repo**, **Edit**, **Connect** (**Disconnect** while
connected), **Run**, **Cancel**, **History** (disabled with no connection), an "In transaction" indicator while the session reports an open
transaction, and a lock icon while the engine enforces read-only (SQLite only). The connection
picker lists saved connections grouped under Production, Test, Development, and Other by tag, each
group by name, with "Choose a connection" for none and "Connection not found" when the pane's saved
id is not in `connections.json`. Under the toolbar the schema tree sits at the left, 220 px wide
until its divider is dragged (at least 120 px, at most 85% of the pane), and the editor over the
results fills the rest, split by a draggable divider; the editor's share of the height is clamped
from 0.15 to 0.85 and starts at 0.45.

**Connecting.** Choosing a connection connects at once. A connect or disconnect reports in the
Messages tab ("Connected to Name (database, PostgreSQL 17.2)."). Run connects first when the pane
has no session. Editing the connection while connected says to reconnect for the change to apply.
Each connect and run carries a generation number, so replies from a superseded one are ignored.
When the core answers `bashboard:needs-password` or `bashboard:auth-failed: ...` (3.36), the page
opens the **password prompt** and connects again with what was typed, as often as the server
refuses it; Cancel ends the attempt ("Not connected: no password was given."). A password goes only
to the core, which remembers it until the app quits, so a later connect or reconnect does not ask.
With **Save password** checked, the page stores it with `db_set_password` once the server has
accepted it, so a wrong one is never saved, and marks the record `savePassword` so later connects
skip the prompt (on Linux with no keyring, the same file-storage confirmation forge tokens use
appears once). A connect that fails for any other reason reports its error in Messages.

**Password prompt.** A small modal titled "Password for Name", with the user and host, an error
line (the server's message, or "The server refused the password." when it gave none, shown for
`auth-failed` only), a password field, **Save password**, **Cancel**, and **Connect**. Its field is
emptied on every way out, and its keys stay out of the workspace keymap. A restored pane's
connect never opens it (see Persistence).

**Connection dialog.** **New** and **Edit** open a popup (the hook dialog's frame). A new connection
starts as SQLite. **New** leads with a **Connection string** field and a **Fill in** button (Enter
in the field does the same): the string goes to `db_propose_string`, with the chosen engine as the
hint when it is PostgreSQL or MySQL and SQL Server otherwise, and the popup gives way to the proposal's own
dialog (**Proposed connections**, below), so a password in the string is held by the core and never
copied into the Password field. A string that does not parse leaves the popup open with the parser's
message. The fields follow the engine:

- **Engine:** PostgreSQL, SQL Server, "MySQL or MariaDB" (the `mysql` engine), or SQLite. Switching
  engine fills the default port (5432, 1433, 3306) when the port is empty or still the old engine's
  default.
- **Name**, then for SQLite a **File** with **Browse** (`db_pick_file`; a picked file names an
  unnamed connection after itself); for the servers **Host** (SQL Server also accepts
  `host\instance`), **Port**, **Database**, and **User**.
- **Sign in with:** Password; Windows authentication (SQL Server, on Windows only; it disables
  User); Token command; None (PostgreSQL and MySQL). A **Password** field with **Save password** appears for
  Password, and its placeholder says whether a password is saved. A typed password is used by
  **Test** and, with Save password checked, stored on **Save**; unchecking Save password on a
  connection that had one deletes the stored password. A token command is an argument list, one
  argument per line so an argument with spaces needs no quoting, with a "Fill from a preset..."
  choice (the presets of 3.36, filled from the host, port, and user typed so far, with `<region>`
  and similar placeholders left to replace; the dialog refuses Test until none remain) and the
  preset's note. The user is optional for a SQL Server token, since the token names it.
- **TLS:** Disable, Prefer, Require, or Verify. A new connection's mode follows the host (Prefer
  for a loopback host, Verify otherwise) until one is chosen. **CA file** (with **Browse**, any
  file) shows only for Verify. **Trust server certificate** carries a warning that the connection is
  encrypted but anyone in between can pose as the server.
- **Read only**, with a note per engine on what it enforces (3.36); the SQL Server note suggests a
  login with only read rights.
- **Allow agents to query (bb db query)**, off by default. Ticking it shows a warning: agents in any
  pane can then read this database through `bb db query`, and writes are blocked only where the
  engine enforces read only. It sets `agentAccess` (3.36).
- **Tag** (none, dev, test, prod) and **Color** with "Use the tag color".

Save needs what `validateConnection` asks for (a name; a file, or a host without spaces, a port from
1 to 65535, an auth the engine offers, a token command, and a user where one is needed). Test
connects through a scratch pane id and reports the server version or the error ("Enter the password
to test."); the core looks a connection up by id, so Test saves the draft first, and Cancel puts the
stored record back as it was, or removes a new one. **Edit** also has **Remove**, which asks
first, then deletes the record and its stored password through `connectionsStore.remove` (the
history file follows, since the core prunes history on every connections save); the pane that
opened it drops its session and returns to the picker. The popup's keys stay out of the workspace
keymap, and Escape cancels. A discovered connection opens the dialog prefilled as a new connection
(**Discovery**, below).

**Connections store.** `connectionsStore` is shared by every pane and the dialog. It loads on
first use, follows `connections://changed` so a hand edit of `connections.json` shows up, and
writes the whole file on each change, putting the old list back when a write fails. Parsing is
lenient: a record without an id, a name, a known engine, or a host (a path for SQLite) is dropped
with a console warning, as is a repeated id; a bad optional field takes its default (the engine's
port, `password` auth or `none` for SQLite, a token command auth with no command falling back to
`password`, TLS mode `prefer` for a loopback host and `verify` otherwise, tag `none`). Removing a
connection also clears its password. `ensureSqlite(path)` returns the saved SQLite connection for a
path (case and slash style ignored on Windows) or saves a new one named after the file.

**Schema tree.** A filter box over a tree that loads one level per expand through `db_schema`
(3.36), at the left of the pane. It loads once connected: the root lists the databases (server
engines) or the folders and attached databases (SQLite), and the connected database is marked.
Expanding a database other than the connected one opens a metadata session on it. Each node has a
kind chip (DB, SC, T, V, MV, fn, P, IX); a column shows its type and **PK** for a primary key, with
its nullability in the tooltip, and an index shows its columns.

- **Filter:** matches names at the levels loaded so far, keeping their ancestors; it never loads
  anything. Escape clears it.
- **Keys:** Up, Down, Home, and End move; Right and Left expand and collapse (or move to the first
  child or the parent); Enter inserts a name or toggles; the Menu key and Shift+F10 open the cursor
  row's menu.
- **A click** anywhere on a row with children (its arrow, chip, or name) expands or collapses
  it, as in the Files tree.
- **Double-click or Enter** on a table, view, materialized view, function, procedure, or column
  inserts its quoted, qualified name at the editor's cursor and focuses the editor.
- **A table or view's menu:** Select top 1000 (`SELECT TOP (1000) * FROM [s].[t]` on SQL Server,
  ``SELECT * FROM `db`.`t` LIMIT 1000`` on MySQL, `SELECT * FROM "s"."t" LIMIT 1000` elsewhere), Count rows (`COUNT_BIG(*)` on SQL Server), Copy
  name, Insert name at cursor, and Refresh. Select top and Count rows add the query to the editor
  (replacing a blank editor, otherwise after the text on a paragraph of its own, terminated with a
  `;`) and run it, through the write confirmation like any run; with a run in progress the query
  is added but not run, and a toast says so. A column's menu has Copy name, Insert name at cursor,
  and Refresh; every other node has Refresh, which reloads that level (or the node's parent when it
  is not loaded yet) keeping everything expanded open.
- **Narrow panes:** a pane under 560 px wide hides the tree whatever was chosen, and the toolbar
  button shows it over the editor; wider, the button hides and shows it, and the choice is saved.

A tree path is not a SQL name (3.36), so the schema and table are what is left after dropping the
database and the folder segment; on MySQL, whose databases are its schemas, the database stands in
as the schema, so a table inserts as `` `db`.`t` ``; and SQLite's `main` is the default schema (an attached database
stands in as the schema). The last table Select top browsed names the `INSERT` export's target.

**Database picker.** For PostgreSQL, SQL Server, and MySQL, a toolbar select lists the databases the tree's
root loaded (with the current one first when the login cannot list it) and picks the connected one.
Choosing another reconnects a PostgreSQL pane with it as the override, and runs `USE` on a SQL
Server or MySQL pane; either reports "Switched to name." (or the error) in Messages and marks the new database
in the tree. The choice is saved with the pane and used on every connect; when a connect with a
saved choice fails (the database was dropped), the pane forgets it and says the next connect uses
the connection's own database. The picker is disabled while a run, fetch, or connect is going.

**Editor.** A CodeMirror 6 editor with line numbers, undo and redo, and Tab indenting, in the
terminal font and the code color scheme (4.22). Its dialect follows the connection's engine
(`@codemirror/lang-sql`: PostgreSQL, MSSQL, MySQL, or SQLite; identifiers quote with backticks on
MySQL; keywords complete in upper case on SQL
Server), and a completion list pops up while typing with the keywords plus the tables and columns the schema tree has loaded
for the connected database: a table in a schema other than `public` (PostgreSQL) or `dbo` (SQL
Server) completes as `schema.table`, and a table's columns complete once it has been expanded. These keys
run in the editor and do nothing while a run is in flight:

| Key | Does |
| --- | --- |
| Ctrl+Enter (Cmd+Enter on macOS), F5 | Runs the selection, or with none the statement (SQL Server: the `GO` batch) at the cursor |
| Ctrl+Shift+Enter | Runs the whole editor |
| Esc | Cancels the running query; with nothing running it stays CodeMirror's |

The **Run** button runs the whole editor. The statement at the cursor is found by splitting on `;`
outside quotes, `"identifiers"`, and comments, with the dialect's own quoting: SQLite also hides a
`;` in backticks, `[brackets]`, and a trigger body between `BEGIN` and `END`; MySQL in
backticks, with a backslash escaping in strings, `#` comments, and `DELIMITER` lines changing the
terminator as the core does, so the cursor in a procedure body takes the whole body; PostgreSQL in `$tag$`
dollar quotes and `E'...'` strings, where a backslash escapes, with nested block comments; SQL
Server, where semicolons are optional, takes the `GO` batch around the cursor instead (a cursor on a
`GO` line belongs to the batch above it, and a selection runs whole, split on `GO` by the core). A
cursor just after a `;` belongs to the statement it ends, one past whitespace to the next, and
trailing blank space to the last. App chords still reach the keymap from the editor, except those
a text field keeps (copy, paste, find, go to line, and send input). An `error` with an offset
underlines the word there with a wavy red line (a single character outside a word), added to the
offset of the run's start in the editor and scrolled into view; the first edit removes it.

**Statement highlight.** With no selection and more than one statement in the editor, the statement
(on SQL Server, the `GO` batch) around the cursor, the one Ctrl+Enter runs, gets a faint accent
left border and background, found by `currentStatementRange` in `queryEditorModel.ts` with the same
splitting as the run. It is not drawn with a selection, with a single statement, or when the text
is over 200,000 characters, so a large script costs no splitting per keystroke.

**History.** The **History** button opens a popover under it listing the connection's query history
(`db_history`, 3.36), loaded on every open so agent runs that finished meanwhile show. A filter box
at the top, focused on open, narrows the entries by a case-insensitive match on the SQL. Each
entry shows when it ran ("just now", "5 min ago", "3 h ago", "yesterday", then a date), an
**agent** badge for a `bb db query` run, a one-line summary (the first non-blank line, with an ellipsis when more follow; the whole SQL on hover),
and the outcome: "12 rows", "cancelled", "error" (the message on hover), or "done" for a run that
returned no rows. Up and Down move the highlight, and Enter or a click picks: the SQL is added to
the editor on a paragraph of its own after the existing text (replacing a blank editor), without
running, and the editor takes focus. A connection with no history says so. Escape or a click outside closes it, and the focus goes back to where it was. **Clear history** asks
inline ("Clear 12 queries?" with **Clear** and **Cancel**, Clear focused) before `db_history_clear`. The popover's keys stay out of
the workspace keymap.

**Write confirmations.** Before a run connects or sends anything, `writeClassifier.ts` reads each
statement's first keyword (after comments and a leading `WITH ... AS (...)` list) and a few
shapes, and the pane asks first for the statements below. A read over a CTE whose body writes
(`WITH x AS (DELETE FROM t RETURNING *) SELECT * FROM x`) counts as that body's write, with the
body's own `WHERE`.

- `UPDATE` or `DELETE` with no top-level `WHERE`, and `DROP`, `TRUNCATE`, and `ALTER`, on any
  connection, while `database.confirmWrites` is on;
- every write (`INSERT`, `UPDATE`, `DELETE`, `MERGE`, `REPLACE`, DDL, `GRANT`, `REVOKE`, `EXEC`,
  `CALL`, `COPY`, `SELECT ... INTO`, and the like; on MySQL also `LOAD`, `HANDLER`, `LOCK`, and a
  `SET` or `START TRANSACTION` that can lift read-only mode) on a connection tagged `prod`,
  whatever `confirmWrites` says, and on a SQL Server connection marked read only.

On SQL Server, where semicolons are optional, a top-level write keyword outside strings, comments,
and brackets also starts a statement. The classifier is a seatbelt, not a parser: it misses a write
hidden in a function call or dynamic SQL and `EXPLAIN ANALYZE DELETE`, and it can flag a harmless
statement, which the dialog says. The popup, with a band in the connection's color, names the
connection and its tag, lists each flagged statement (trimmed to six lines) with its reason, and
has **Cancel** (focused, so a stray Enter runs nothing) and **Run**. Cancel, Escape, and an outside
click cancel the run ("Not run: the write was not confirmed."); its keys stay out of the workspace
keymap.

**Results.** A tab for each result set ("Result 1", and so on) and a Messages tab. A new run
clears them and shows Messages until the first result starts, then that result. Messages holds the
connect line, notices such as "3 rows affected", `PRINT` text and server notices, errors (with the
engine's code in parentheses), the SQL Server cancel notice, "Query cancelled.", and "Finished in
132 ms." A result tab has a **Grid** and a **JSON** toggle, per tab. JSON is a read-only
CodeMirror view of the rows as an array of objects keyed by column name (an empty name becomes
`columnN`, a repeat gets `_2`, `_3`), parsing the text of a JSON column when it parses and leaving
a cut value as its kept text; it is drawn when first shown and redrawn only once the result has
ended, since redrawing per 200-row batch would cost quadratic time. Zoom − and + buttons at the
right of the tab row, or Ctrl+wheel over the results, step one zoom for every result's grid and
JSON view and for Messages, on the levels the Files pane uses (4.12), saving to
`textZoom.databaseResults`; the grid scales its text, row and header heights, and column widths
together, keeping a dragged width's share. A **×** button at the far right of the tab row clears
the result tabs and Messages while no run or fetch is going; it is hidden when there is nothing to
clear.

A **Filter rows** box sits in the results header beside the Grid and JSON toggle and the zoom
buttons, on a result tab only. It keeps the rows where any column's shown text contains what was
typed (case-insensitive; `NULL` never matches, `filterOrder` in `resultGridModel.ts`), for the grid
and the JSON view alike. The text is kept per result tab, and a new run clears it. Escape in the
box clears it, and a second Escape returns focus to the grid. Ctrl+F (Cmd+F on macOS) with the
grid focused moves focus to the box, and so does the workspace `find` key (4.5) while a result tab
is shown. Rows that arrive from **Fetch more** are filtered too. The filter changes only what is
shown: Export still exports every fetched row.

**Grid.** Rows and columns are virtualized: only those in view (plus a small overscan) are in the
DOM, 22 px rows under a 36 px header (at 100% zoom) showing each column's name and type, so 100,000 rows scroll
smoothly. Values are text, never markup. `NULL` is styled apart from an empty string, numbers
(and text in a numeric-typed column) align right, a cut value is marked, and a drawn value is cut
at 400 characters. Dragging a header's edge resizes its column, and double-clicking it fits the
column to its widest fetched value or its header, whichever is wider; a click sorts the fetched rows
locally, ascending, then descending, then back to arrival order, with NULLs last, and a note above
the grid says "Sorted locally by ...; only the fetched rows". Rows arriving after a sort join it.

- **Selection.** Click selects a cell, drag or Shift+click a range; the arrows, Page Up and Page
  Down, Home, and End move it, with Shift extending; Ctrl+A selects everything fetched.
- **Copy.** Ctrl+C copies the range as tab-separated text, which pastes into a spreadsheet, quoting
  a field that holds a tab, a line break, or a quote; Ctrl+Shift+C adds the column names as a first
  line. A cut value copies its kept part.
- **Cell viewer.** Double-click, or Enter on the focused cell, opens a dialog with the column,
  its type, the row, and the value's length (characters, or bytes of hex for binary), the value in
  a scrollable block, and **Copy**. JSON is pretty-printed when it parses (always for a JSON
  column, and for any text starting with `{` or `[`). A cut value shows its kept part while
  `db_cell` loads the whole one, and keeps the kept part with a note when the load fails. Escape
  closes it.
- **Row viewer.** Shift+Enter on the focused cell opens a dialog titled "Row N" (N counts the
  displayed rows from 1) listing each column with its name, its type muted, and its value in the
  styles the grid uses for `NULL` and an empty string; a cut value is marked "cut". **Copy as
  JSON** copies the row with the keys the JSON view uses. **Previous** and **Next**, and the Up,
  Down, Page Up, and Page Down keys, step through the displayed rows, so a sort or a filter sets
  the order, and move the grid's selection along; Escape closes it. Values are set as text, never as markup.

**Footer.** "1,000 rows, more available · 132 ms" for the shown result (the time is left out while
a run is going), led by "N of M rows match" while a filter is active; "Running..." or "Fetching..." before a result exists. While the result's cursor is
open, **Fetch more** reads the next `database.rowLimit` rows into the same grid and **Fetch all**
reads the rest up to `database.maxRows` rows in all (disabled when the result already holds that
many). **Export** shows beside them for any result and is disabled while a run or fetch is going.

**Export.** The Export menu offers CSV, JSON, Markdown, and SQL INSERT, each under **Copy to
clipboard** or **Save to file**, and exports the shown result through `db_export` (3.36), so cut
values export whole. The rows are those fetched so far; Save all rows to file (below) writes the rest too.
Markdown is the format for pasting into an agent's prompt. A clipboard export over 1,000 rows
asks first (Save to file avoids the prompt). The `INSERT` target is the table the tree's last Select
top browsed (`schema.table`), else `result`. A toast reports the rows copied or the file written;
a cancelled save dialog does nothing.

While the result has more rows and holds no more than `database.maxRows`, the menu adds a **Save all rows to file** heading with the four
formats, which export through `db_export_all` (3.36): the fetched rows, then the rest of the result
read from its open cursor, with no `database.maxRows` cap. While it runs the footer reads
"Exporting 120,000 rows...", the toolbar's **Cancel** (and Esc in the editor) calls `db_cancel`, and Run, Fetch more,
Fetch all, and Export are disabled. A toast reports the end ("Saved N rows as CSV to path", or
"Export cancelled"). The cursor is closed afterward, so Fetch more and Fetch all go away, and the
grid keeps only the rows it had fetched.

**Title strip.** The title is the connection's name, "Database" with none. A 3 px band runs along
the top of the strip in the connection's `color` when that is `#rgb` or `#rrggbb` (anything else
could inject CSS through the inline style), else its tag's color: green for `dev`, amber for
`test`, red for `prod`, and no band for `none`. The kind icon is a database glyph on Windows and a
line drawing elsewhere (4.11).

**Discovery.** Other panes open a Database pane on a connection. None is saved without the user
confirming it, except a SQLite file, whose connection is just its path.

- **Files pane** (4.12): a `.db`, `.sqlite`, `.sqlite3`, or `.db3` file's row menu offers **Open in
  Database**, which opens a pane beside the Files pane on the saved connection for that path, or on
  a new one named after the file. Dropping such a file on a Database pane (the path drag of 4.4)
  does the same in that pane; any other file gets a toast.
- **Containers pane** (4.16): a container whose image is `postgres`,
  `mcr.microsoft.com/mssql/server`, `mysql`, or `mariadb` (any tag or registry prefix) with a
  published TCP port offers **Open in Database**. The port is the first one that maps the engine's
  default, else the first published TCP port. The environment is read when the item is chosen, with
  `container_db_env` (3.10), for the user (`POSTGRES_USER`, else `postgres`; `sa` for SQL Server;
  `MYSQL_USER` or `MARIADB_USER`, else `root`) and the database (`POSTGRES_DB`; `MYSQL_DATABASE` or
  `MARIADB_DATABASE`).
- **Ports pane and dashboard Ports section** (4.19): a listener whose program is `postgres`,
  `sqlservr`, `mysqld`, or `mariadbd` offers **Open in Database**, prefilled with the port and no
  user.

A container or listener opens the connection dialog prefilled as a new connection (name from the
container, or "program (port N)"; host `localhost`, TLS Prefer, password auth with Save password off,
and for SQL Server Trust server certificate on, since the image's certificate is self-signed). Saving
selects it and connects, which asks for the password; Cancel leaves the pane on its connection picker.
The draft is never saved with the workspace.

**Proposed connections.** `bb db add` and `bb db import` (3.36) hand the pane connections the core
is holding. `appEvents.ts` listens for `db://proposal` and, at startup, reads `db_proposals_pending`
for any that arrived while a reloaded page was not listening (several pending at once are taken as
a scan's candidates). `handleProposals` runs each wire proposal through `normalizeProposal`, which
passes the draft through the `connections.json` parser, since the core leaves out false and empty
fields; a draft the dialog cannot show (no engine, or no host or file) is cancelled at once, so the
core does not hold its password until the idle wipe. A proposal already taken up is skipped.

A single proposal (`bulk` false, from `bb db add`) opens the connection dialog, one at a time, each
after the one before it. The dialog opens prefilled as a new connection, or with no name when the
proposal has none, and shows above its fields the `source` when there is one, "The engine was
guessed from the connection string. Check it before saving." when the engine was guessed, and "Left
out: ..." naming each keyword the parser skipped. When the core holds a password (`passwordFound`)
the Password field is disabled with the placeholder "Password found in config", and the dialog
never sends one: **Test** saves the draft, calls `db_proposal_attach` with the draft's id, and
connects with the core's copy, and **Save password** decides what the settle does with it (the
credential store, or the core's memory for the session). If a saved connection has the same engine,
host (without case), port (the engine's default when absent), database, and user, or for SQLite the
same file, the dialog is titled "Update connection" and edits that connection: where and how to
connect come from the proposal, and the saved connection keeps its id, name, color, tag, read only,
and agent access.

Save and Cancel end in `db_proposal_settle`: the saved connection's id, name, and Save password
choice, or null. On Linux with no keyring, a refused store (`NEEDS_FILE_PERMISSION`) asks the
file-storage question once and retries with `allowFile`; declining settles with the password not
saved, so the core keeps it for the session only. Each proposal's outcome reaches the waiting `bb`
only after the core stored the password.

**Import from repo.** The toolbar's **Import from repo** scans the open repo (the folder of the
tab's repo; with none, a toast says "Open a repo in this tab to import its connection strings.")
with `db_import_scan(root, true)` and opens a list titled "Import from repo". Each row shows the
name, the engine, target, database, and tag, the source, "password found" when the file held one,
and **Add**, or **Update** when a saved connection matches (as above). A row opens the connection
dialog on that candidate; the list stays open so several can be taken in turn, with one dialog at
a time. A Save settles that candidate and marks its row "saved as Name"; a Cancel in the dialog
leaves the row pickable. Closing the list (**Close**, Escape, or a click outside) settles every
candidate not saved as cancelled, so the core drops the passwords it held. With no candidates it
says "No connection strings found in <folder>". `bb db import` opens this same list from a bulk
proposal, with no folder in its empty text.

**Unsaved-connections banner.** The first time a pane is shown with the saved connections loaded
(once per pane), it scans the open repo with `db_import_scan(root, false)`: the core holds nothing,
no password reaches the page, and nothing opens unprompted. Candidates that no saved connection
matches make a slim bar under the toolbar, "2 connection strings in repo aren't saved." (singular
"1 connection string in repo isn't saved."), with **Review** and **Dismiss**. Review opens the
list above and then checks again, so what was saved stops counting. Dismiss hides the bar for that
repo until the set of unsaved candidates changes, a fingerprint of their names and sources (never
values) kept for the app session.

**Persistence.** The pane saves `connectionId`, `queryId`, `divider`, `database` (the toolbar's
choice, absent for the connection's own), `treeCollapsed`, and `treeWidth` (px) with the workspace
(section 7). The
editor's text saves to `queries/<queryId>.sql` (3.7) half a second after typing stops and with the
other pads when the window closes; a restored pane loads it back, and text typed before the file
arrives wins over it. A pad whose file has not loaded never saves, so a failed read cannot
overwrite the file. Results and the tree's expansion are not saved. A restored pane makes one quiet
connect when first shown, whatever its auth: it succeeds with a saved password, one the core
remembers, a token command, `integrated`, or `none`; when a password is needed, Messages says "Name
needs a password; Connect asks for it." and the pane stays unconnected until Connect, which opens
the prompt. A layout keeps the connection id, `database`, `treeCollapsed`, and `treeWidth` and saves a null
`queryId`, so it opens a fresh query.

**Opened by `bb db open`.** The `database` CLI action (3.36, the `/db` route) opens a new pane
through `openPane` beside the calling terminal, or in a tab or collapsed, with the connection
selected and the SQL as its editor's text (saved to a fresh query file like typing, though not an
edit). Without `run` the pane makes the restored pane's quiet connect. With `run` it runs the whole
editor instead when first shown, which connects with the password prompt, since the user asked to
see the results; the write confirmations apply as to any run. The SQL and `run` are not part of the
saved state.

**Closing.** Closing the pane disconnects its session and deletes its query file once a pending
save has been cancelled, as for a scratch pad (4.15). Ctrl+W on a pane with text asks first
("Closing Name deletes its query."), and so do closing its tab and replacing it from the kind menu
(4.11). A pane whose file has not loaded counts as having text.
