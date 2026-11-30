# Database

Section numbers are ids shared across `docs/design/`; [the index](README.md#index) maps each to its file.

The Database pane connects to a saved database and runs SQL from an editor into a results grid,
with a schema tree beside the editor. It opens PostgreSQL (including Azure Database for PostgreSQL
and Amazon RDS), SQL Server (local, Azure SQL, and RDS), and SQLite. A saved MySQL record is kept
and editable, and a connect refuses it with "This database engine is not supported yet." The
proposal for the whole feature, including what is still proposed (MySQL and MariaDB, repo config
suggestions, `bb db`, and streaming an export past `database.maxRows`), is
[proposals/database-pane.md](proposals/database-pane.md).

## 3.36 Database (`src-tauri/src/database/`)

`mod.rs` holds the `Session` trait and `open_session`, `types.rs` the wire format, the connection
record, `Secret`, and `Credential`, and one module per engine implements the trait. `tls.rs` and
`token.rs` are shared by the server engines, `export.rs` formats results, and `commands/` holds the
Tauri commands (`mod.rs`) and the state behind them (`state.rs` for panes and runs, `auth.rs` for
credentials, `metadata.rs` for the schema tree's sessions). The page never sends a connection
record: `db_connect` takes a connection id and the core reads the record from `connections.json`
(3.7), so a pane can reach only what the user's own file names.

| Engine | Module and crate | Threading |
| --- | --- | --- |
| PostgreSQL | `postgres.rs` and `postgres/` (`script`, `values`, `schema`), on `tokio-postgres` with TLS through `tokio-postgres-rustls` | A worker task and a connection-driver task on the app's async runtime |
| SQL Server | `sqlserver.rs` and `sqlserver/` (`connect`, `batches`, `capture`, `values`, `schema`), on `tiberius` 0.12 (its own rustls on the `ring` provider; `winauth` on Windows) | A `db-sqlserver` thread running a current-thread runtime |
| SQLite | `sqlite.rs`, on `rusqlite` with `bundled` | A `db-sqlite` thread fed by a command queue |
| MySQL | none | |

The SQLite and SQL Server threads exist because a result that stopped at the row limit keeps its
cursor or stream open between commands, and that cursor borrows the connection. Every engine owns
its connection behind a command queue, so `run` and `fetch_more` queue their work and return.

**Records.** A `ConnectionRecord` has `id`, `name`, `engine` (`postgres`, `sqlserver`, `sqlite`,
or `mysql`), `host`, `port`, `database`, `user`, `path` (SQLite's file), `auth` (`password`,
`integrated`, `tokenCommand`, or `none`), `tokenCommand` (an argument list), `savePassword`, `tls`
(`mode`, `caFile`, `trustServerCertificate`), `readOnly`, `tag` (`none`, `dev`, `test`, or
`prod`), and `color`. It holds no secret. A connect validates the record first: it needs an id and
a name; a SQLite record needs a `path`; any other engine needs a `host`, `tokenCommand` needs a
command, and `integrated` applies only to SQL Server. A missing `auth` means `password` for the
server engines and none for SQLite, whatever else the record says.

**Sessions.** Each pane has at most one session in `DatabaseState`, so a transaction or temp table
carries across the pane's runs. A session is behind the `Session` trait: `info`, `run`,
`fetch_more`, `in_transaction`, `interrupter`, `cell_value`, `schema`, `result_snapshot`,
`switch_database`, and `close`. The engine reports through an event sink and ends every run or
fetch with `done`. `db_connect` closes any session the pane already had, and `db_disconnect` closes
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
  PostgreSQL.
- `integrated`: no credential; SQL Server on Windows signs in as the Windows account (SSPI).
  Elsewhere the connect fails with "Windows authentication works only on Windows."
- `none`: no credential. SQL Server refuses it ("SQL Server needs a login: use password, Windows,
  or token command authentication.").

A password lives in a `Secret`, wiped when dropped, and is removed from any error text a connect
returns (each occurrence becomes `********`). It never goes back to the page, a log,
`connections.json`, or the saved workspace. A password the server rejects fails the connect with
`bashboard:auth-failed: <the engine's connect error>` and the core forgets its in-memory copy, so
the next connect asks; the prefix applies to `password` auth only, and the page answers both
password errors with a prompt (4.33). A rejected login is recognized by the engine's own code:
PostgreSQL ends its connect errors with the SQLSTATE in parentheses (`(28P01)` or `(28000)` mean a
refused login), and SQL Server ends them with "(error 18456)". A password typed on the Test button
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
| Amazon RDS IAM (PostgreSQL) | `aws rds generate-db-auth-token --hostname <host> --port <port> --username <user> --region <region>` | The password |

RDS for SQL Server has no IAM authentication; it uses a password or Active Directory.

**TLS.** `tls.mode` is `disable`, `prefer`, `require`, or `verify`. With no mode, a loopback host
(`localhost`, `::1`, `[::1]`, or `127.*`, the rule `connectionsModel.ts` shares) prefers TLS and
every other host verifies. `trustServerCertificate` turns any mode but `disable` into `require`.

| Mode | PostgreSQL | SQL Server |
| --- | --- | --- |
| `disable` | No TLS | No TLS |
| `prefer` | Encrypts without checking the certificate when the server offers TLS, else plain | Encrypts without checking the certificate; when that attempt fails before the server answers the login, tries again without TLS |
| `require` | Encrypts without checking the certificate | The same |
| `verify` | The platform verifier plus every certificate in the PEM file `caFile` names | The OS roots, or the one certificate `caFile` names (`.pem`, `.crt`, or `.der`; tiberius reads a single certificate) |

`require` and `prefer` still check the handshake signatures, so the session key belongs to whoever
holds the certificate. A `caFile` that cannot be read, or holds no PEM certificate, fails a
PostgreSQL `verify` connect with the path in the message. Amazon RDS needs `verify` with `caFile`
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
statement's row count becomes "N rows affected". tiberius 0.12 reports those, and the transaction
and `USE` changes a script makes, only through `tracing`, so the session thread runs under a
subscriber that keeps them (`capture.rs`).

**Run events.** `db_run` streams these over a `Channel`, each a JSON object with a `type` field
and camelCase keys:

| `type` | Fields | Meaning |
| --- | --- | --- |
| `resultStart` | `resultIndex`, `columns` | A result set begins. Each column has `name`, `typeName` (the declared or engine type, empty for a SQLite expression), `nullable` (null when the engine does not say), and `json` (a declared SQLite `json` or `jsonb` column, or a PostgreSQL `json` or `jsonb` column) |
| `rows` | `resultIndex`, `rows` | Up to 200 rows, sent as they are read so the first rows show at once |
| `resultEnd` | `resultIndex`, `rowCount`, `more` | The result stopped. `rowCount` counts every row read from it so far, across fetches; `more` is set only while its cursor stays open |
| `message` | `text` | Rows affected ("3 rows affected"), notices and `PRINT` text, a timeout notice, the SQL Server cancel notice |
| `error` | `message`, `code`, `offset` | The script stopped on an error. `code` is the engine's name for it (`SQLITE_CONSTRAINT`, a PostgreSQL SQLSTATE such as `23505`, a SQL Server error number); `offset` is null unless the error has a position |
| `done` | `elapsedMs`, `inTransaction`, `cancelled` | The run or fetch ended; always last |

`src/databaseModel.ts` mirrors them, so a field renamed in `types.rs` is a breaking change there.

**Scripts.** A SQLite script is one string that the engine splits into statements; PostgreSQL and
SQL Server split as above. A statement with result columns is a result set, numbered from 0 in
order across the whole script (across batches on SQL Server); one without runs and, when it changes
rows, sends a "N rows affected" message. The script stops at its first error, which is streamed,
and then `done` arrives.

**The row limit is applied at fetch time.** The page passes `database.rowLimit` as `limit` with
each run and fetch; the core reads that many rows from a result set and then one more to learn
whether any remain, and never rewrites the SQL. When rows remain and the result is the script's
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

| | PostgreSQL | SQL Server |
| --- | --- | --- |
| Booleans | `bool` | `bit` |
| Past 2^53 or exact decimals | `int8`, `xid8`, `numeric`, and `money` as strings with every digit | `bigint` as a string; `decimal` and `numeric` as strings with every digit of their scale |
| `money` | A string, full precision | `money` and `smallmoney` as a string with four places, but tiberius 0.12 decodes them as a double, so values past about 900 billion lose their last digits; cast to `decimal` in the query to keep them |
| Dates and times | ISO 8601; `timestamptz` in UTC with a `Z` | ISO 8601; `datetimeoffset` as its own local time with the offset; `datetime` to milliseconds |
| Identifiers | `uuid` lowercase | `uniqueidentifier` uppercase |
| JSON | `json` and `jsonb` as text, the column marked `json` | no JSON type; text |
| Binary | `bytea` as a cut binary | `binary` and `varbinary` as a cut binary |
| Everything else | Arrays, ranges, composites, and enums as text; a type without a decoder shows as text when its bytes are text, else as `\x` hex | `xml` as text |

**Read-only.** `readOnly` opens a SQLite file with `SQLITE_OPEN_READ_ONLY`, so the database
refuses writes, and `SessionInfo.readOnlyEnforced` is true. PostgreSQL runs `SET
default_transaction_read_only = on` at connect, which stops accidental writes but which a query can
turn off, so `readOnlyEnforced` is false. SQL Server has no session read-only mode and enforces
nothing (`readOnlyEnforced` is false); there `readOnly` makes the page confirm every write (4.33).
Otherwise a SQLite file opens read-write without `SQLITE_OPEN_CREATE`, so a mistyped path fails with
"The database file ... does not exist" and creates no empty file.

**Errors.** The `offset` of an `error` is in UTF-16 code units into the submitted script, the
indexing a JavaScript string and CodeMirror use. SQLite maps the byte offset it reports for a
statement that failed to prepare within the unprepared remainder of the script; an error while
stepping a statement has none. PostgreSQL maps the server's 1-based character `position` within the
failing statement to the script. SQL Server maps the server's line number within the batch to the
start of that line in the whole script, and gives none for an error raised inside a procedure. An
interrupt is not an error: the run ends with `done` and `cancelled: true`.

**Cancel and timeout.** `db_cancel(runId)` calls the session's interrupter, which acts only while
a run or fetch is in flight, so a late cancel never lands on the next run; an unknown run id does
nothing. The engines stop differently:

- SQLite interrupts the statement.
- PostgreSQL sends a cancel request through a second connection (with the same TLS), then closes
  the connection if the run has not stopped within 5 seconds, so a busy server or a proxy that
  drops cancels still frees the pane. The session reports itself dropped and the next run
  reconnects.
- SQL Server has no way to cancel, since tiberius 0.12 cannot send an attention packet and a
  stream dropped mid-result leaves the connection unusable. Cancel closes the connection (the
  server rolls back an open transaction), the session reports itself dropped, and the commands send
  a `message` before `done`: "SQL Server has no way to stop a running query, so cancelling closed
  the connection: its temp tables, SET options, and any open transaction are gone. The next run
  reconnects." A timeout does the same. Since that notice reports the lost transaction, the
  session clears its transaction flag, and the next run reconnects without a second error.

With `database.queryTimeoutSeconds` above 0, each run and fetch is watched by a timer thread: when
`done` has not arrived in time it sends the message "The query timed out after N seconds
(database.queryTimeoutSeconds)." and interrupts, and the run ends cancelled. The message and the
events share a lock, so the message always comes before `done`.

**Transactions.** `done` and `SessionInfo` report whether a transaction is open: SQLite's
autocommit flag, SQL Server's `@@TRANCOUNT` read after each run, and for PostgreSQL a probe that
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
the open transaction before changing the database."). SQL Server runs `USE [name]` on the open
session, so temp tables and settings stay, and reconnects into the database only when the session
is gone and no transaction is open. SQLite has nothing to switch to.

**Schema.** `db_schema(connectionId, database, path)` returns the children of one tree node, `[]`
for the root. A `SchemaNode` has `name`, `kind` (`database`, `schema`, `folder`, `table`, `view`,
`matview`, `function`, `procedure`, `column`, or `index`), `path` (the names from the root to the
node, which is what `db_schema` takes to list its children), `expandable`, `detail` (a column's type
or an index's columns), `primaryKey`, and `nullable`. It runs on a metadata session, never the
pane's, so a long query never blocks browsing: one per (connection id, database), shared by every
pane on that connection, opened on demand with the same credential resolution as a connect (minus a
typed password, so a password connection needs one saved or typed earlier this run, and a token
command runs again), closed after 5 idle minutes by a sweep, replaced once when a kept session fails,
and dropped as soon as `connections://changed` alters or removes its record. Each engine reads
its own catalog, and a catalog query the server refuses degrades that level to empty rather than
failing the tree:

| Engine | Levels |
| --- | --- |
| PostgreSQL (`pg_catalog`) | `[]` lists the databases that allow connections and are not templates; a database lists its schemas, hiding `pg_toast` and the temporary ones; a schema lists the folders Tables, Views, Materialized views, and Functions; a table expands to columns (type from `format_type`, nullability, primary key) and an Indexes folder. A session serves one database, so a path into another is refused and the commands open a metadata session per database |
| SQL Server (`sys`) | `[]` lists the databases the login can access; a database lists schemas that hold objects; a schema lists Tables, Views, and Procedures; a table or view expands to columns (type with length or precision, nullability, primary key) and an Indexes folder. The session's own database is read without a database prefix, the only form Azure SQL Database accepts |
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
  as `TRUE` and `FALSE` on PostgreSQL and `1` and `0` on SQLite and SQL Server, binary as
  `'\x..'::bytea`, `0x..`, or `X'..'`, and NULL. `table` names the target, split on `.` with each
  part quoted; `result` when absent.

**Containers.** `container_db_env(id)` (3.10) supplies the user and database a discovered
container prefills; the commands in this section never read container state.

| Command | Does |
| --- | --- |
| `db_connect(paneId, connectionId, password?, database?) -> SessionInfo` | Opens the pane's session. `database` overrides the record's. `SessionInfo` is `serverVersion` ("PostgreSQL" or "SQL Server" or "Azure SQL" or "SQLite" and the server's version), `database` (`main` for SQLite), `readOnlyEnforced`, `inTransaction`, and `databases` (whether the engine has a database list to pick from: PostgreSQL and SQL Server) |
| `db_disconnect(paneId)` | Closes the pane's session and drops its runs |
| `db_run(paneId, sql, limit, onEvent) -> runId` | Starts a run; its events arrive on the channel. `limit` is at least 1 |
| `db_cancel(runId)` | Interrupts the run (per engine, above) |
| `db_fetch_more(runId, resultIndex, limit)` | Continues a result whose cursor is open; its events arrive on the run's original channel |
| `db_cell(paneId, resultIndex, row, col) -> { text, binary }` | The whole value of a cell of the pane's last run |
| `db_schema(connectionId, database, path) -> SchemaNode[]` | One level of the schema tree |
| `db_export(runId, resultIndex, format, toFile, table?) -> { text, path, rows }` | The kept result as text, or written to a file the save dialog chose |
| `db_use_database(paneId, name)` | Switches the pane's database (above) |
| `db_set_password(connectionId, password, allowFile?)`, `db_clear_password(connectionId)` | The credential store, as above |
| `db_pick_file(current?, any?) -> path or null` | The native file picker, filtered to `db`, `sqlite`, `sqlite3`, and `db3` files unless `any` is true (a CA file), with an All files filter, starting in the folder of `current` when it has one; null when cancelled |

`connections_load`, `connections_save`, `query_save`, `query_load`, and `query_delete` are the
workspace commands for the connections file and query pads (3.7).

## 4.33 Database pane (`src/databasePane.ts`)

The pane is `databasePane.ts`, with the editor in `queryEditor.ts` (keys in
`queryEditorModel.ts`), the grid in `resultGrid.ts` (virtualization, selection, and sort in
`resultGridModel.ts`), the cell viewer in `cellViewer.ts`, the schema tree in `schemaTree.ts` (pure
parts in `schemaTreeModel.ts`) inside `databaseSidebar.ts`, the toolbar's database picker in
`databasePicker.ts`, the connection popup in `connectionDialog.ts` (token presets in
`connectionPresets.ts`), the password prompt in `passwordPrompt.ts`, the write confirmation in
`writeConfirmDialog.ts`, the shared connection list in `connectionsStore.ts` (shape, parsing, and
validation in `connectionsModel.ts`), the core calls in `databaseApi.ts`, and the pure parts in
`databaseModel.ts` (run state, result shaping), `databasePaneModel.ts`, `sqlDialect.ts`
(quoting, statement and `GO` splitting), and `writeClassifier.ts`. Connecting with the prompt is
`databasePaneConnect.ts`, the Export menu `databasePaneExport.ts`, and discovery's drafts
`databaseDiscovery.ts`. A Database pane has no folder.

**Opening.** The `openDatabase` action (no default key), the kind menu, and the Launch menu (key
`d`, 4.6) open one. It is not a singleton: each pane holds its own connection, editor text, and
results, so two connections sit side by side, and opening one always makes a new pane, as a split
of the focused pane (or beside the pane that offered Open in Database). Discovery opens one on a
connection too (below).

**Toolbar.** A button that shows or hides the schema tree, a connection picker, a database picker
(PostgreSQL and SQL Server, while connected), **New**, **Edit**, **Connect** (**Disconnect** while
connected), **Run**, **Cancel**, an "In transaction" indicator while the session reports an open
transaction, and a lock icon while the engine enforces read-only (SQLite only). The connection
picker lists saved connections grouped under Production, Test, Development, and Other by tag, each
group by name, with "Choose a connection" for none and "Connection not found" when the pane's saved
id is not in `connections.json`. Under the toolbar the schema tree sits at the left, and the editor
over the results fills the rest, split by a draggable divider; the editor's share of the height is
clamped from 0.15 to 0.85 and starts at 0.45.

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

**Connection dialog.** **New** and **Edit** open a popup (the hook dialog's frame). A new
connection starts as SQLite. The fields follow the engine:

- **Engine:** PostgreSQL, SQL Server, or SQLite; MySQL is listed only for a record that already
  has it, with a note that it can be edited and saved but not opened (its **Test** is disabled).
  Switching engine fills the default port (5432, 1433) when the port is empty or still the old
  engine's default.
- **Name**, then for SQLite a **File** with **Browse** (`db_pick_file`; a picked file names an
  unnamed connection after itself); for the servers **Host** (SQL Server also accepts
  `host\instance`), **Port**, **Database**, and **User**.
- **Sign in with:** Password; Windows authentication (SQL Server, on Windows only; it disables
  User); Token command; None (PostgreSQL). A **Password** field with **Save password** appears for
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
- **Read only**, with a note per engine: SQLite opens the file without write access; PostgreSQL
  sets `default_transaction_read_only`, which a query can turn off; SQL Server confirms every write
  and suggests a login with only read rights.
- **Tag** (none, dev, test, prod) and **Color** with "Use the tag color".

Save needs what `validateConnection` asks for (a name; a file, or a host without spaces, a port from
1 to 65535, an auth the engine offers, a token command, and a user where one is needed). Test
connects through a scratch pane id and reports the server version or the error ("Enter the password
to test."); the core looks a connection up by id, so Test saves the draft first, and Cancel puts the
stored record back as it was, or removes a new one. The popup's keys stay out of the workspace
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
- **Double-click or Enter** on a table, view, materialized view, function, procedure, or column
  inserts its quoted, qualified name at the editor's cursor and focuses the editor.
- **A table or view's menu:** Select top 1000 (`SELECT TOP (1000) * FROM [s].[t]` on SQL Server,
  `SELECT * FROM "s"."t" LIMIT 1000` elsewhere), Count rows (`COUNT_BIG(*)` on SQL Server), Copy
  name, Insert name at cursor, and Refresh. Select top and Count rows add the query to the editor
  (replacing a blank editor, otherwise after the text on a paragraph of its own, terminated with a
  `;`) and run it, through the write confirmation like any run; with a run in progress the query
  is added but not run, and a toast says so. A column's menu has Copy name, Insert name at cursor,
  and Refresh; every other node has Refresh, which reloads that level (or the node's parent when it
  is not loaded yet) keeping everything expanded open.
- **Narrow panes:** a pane under 560 px wide hides the tree whatever was chosen, and the toolbar
  button shows it over the editor; wider, the button hides and shows it, and the choice is saved.

A tree path is not a SQL name (3.36), so the schema and table are what is left after dropping the
database and the folder segment, and SQLite's `main` is the default schema (an attached database
stands in as the schema). The last table Select top browsed names the `INSERT` export's target.

**Database picker.** For PostgreSQL and SQL Server, a toolbar select lists the databases the tree's
root loaded (with the current one first when the login cannot list it) and picks the connected one.
Choosing another reconnects a PostgreSQL pane with it as the override, and runs `USE` on a SQL
Server pane; either reports "Switched to name." (or the error) in Messages and marks the new database
in the tree. The choice is saved with the pane and used on every connect; when a connect with a
saved choice fails (the database was dropped), the pane forgets it and says the next connect uses
the connection's own database. The picker is disabled while a run, fetch, or connect is going.

**Editor.** A CodeMirror 6 editor with line numbers, undo and redo, and Tab indenting, in the
terminal font and the code color scheme (4.22). Its dialect follows the connection's engine
(`@codemirror/lang-sql`: PostgreSQL, MSSQL, or SQLite; keywords complete in upper case on SQL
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
`;` in backticks, `[brackets]`, and a trigger body between `BEGIN` and `END`; PostgreSQL in `$tag$`
dollar quotes and `E'...'` strings, where a backslash escapes, with nested block comments; SQL
Server, where semicolons are optional, takes the `GO` batch around the cursor instead (a cursor on a
`GO` line belongs to the batch above it, and a selection runs whole, split on `GO` by the core). A
cursor just after a `;` belongs to the statement it ends, one past whitespace to the next, and
trailing blank space to the last. App chords still reach the keymap from the editor, except those
a text field keeps (copy, paste, find, go to line, and send input). An `error` with an offset
underlines the word there with a wavy red line (a single character outside a word), added to the
offset of the run's start in the editor and scrolled into view; the first edit removes it.

**Write confirmations.** Before a run connects or sends anything, `writeClassifier.ts` reads each
statement's first keyword (after comments and a leading `WITH ... AS (...)` list) and a few
shapes, and the pane asks first for:

- `UPDATE` or `DELETE` with no top-level `WHERE`, and `DROP`, `TRUNCATE`, and `ALTER`, on any
  connection, while `database.confirmWrites` is on;
- every write (`INSERT`, `UPDATE`, `DELETE`, `MERGE`, `REPLACE`, DDL, `GRANT`, `REVOKE`, `EXEC`,
  `CALL`, `COPY`, `SELECT ... INTO`, and the like) on a connection tagged `prod`, whatever
  `confirmWrites` says, and on a SQL Server connection marked read only.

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
ended, since redrawing per 200-row batch would cost quadratic time.

**Grid.** Rows and columns are virtualized: only those in view (plus a small overscan) are in the
DOM, 22 px rows under a 36 px header showing each column's name and type, so 100,000 rows scroll
smoothly. Values are text, never markup. `NULL` is styled apart from an empty string, numbers
(and text in a numeric-typed column) align right, a cut value is marked, and a drawn value is cut
at 400 characters. Dragging a header's edge resizes its column; a click sorts the fetched rows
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

**Footer.** "1,000 rows, more available · 132 ms" for the shown result (the time is left out while
a run is going); "Running..." or "Fetching..." before a result exists. While the result's cursor is
open, **Fetch more** reads the next `database.rowLimit` rows into the same grid and **Fetch all**
reads the rest up to `database.maxRows` rows in all (disabled when the result already holds that
many). **Export** shows beside them for any result and is disabled while a run or fetch is going.

**Export.** The Export menu offers CSV, JSON, Markdown, and SQL INSERT, each under **Copy to
clipboard** or **Save to file**, and exports the shown result through `db_export` (3.36), so cut
values export whole. The rows are those fetched so far, so Fetch all first for a complete export.
Markdown is the format for pasting into an agent's prompt. A clipboard export over 1,000 rows
asks first (Save to file avoids the prompt). The `INSERT` target is the table the tree's last Select
top browsed (`schema.table`), else `result`. A toast reports the rows copied or the file written;
a cancelled save dialog does nothing.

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
- **Containers pane** (4.16): a container whose image is `postgres` or
  `mcr.microsoft.com/mssql/server` (any tag or registry prefix) with a published TCP port offers
  **Open in Database**. The port is the first one that maps the engine's default, else the first published
  TCP port. The environment is read when the item is chosen, with `container_db_env` (3.10), for
  the user (`POSTGRES_USER`, else `postgres`; `sa` for SQL Server) and `POSTGRES_DB`.
- **Ports pane and dashboard Ports section** (4.19): a listener whose program is `postgres` or
  `sqlservr` offers **Open in Database**, prefilled with the port and no user.

MySQL and MariaDB containers and listeners offer nothing, since the core cannot open that engine.

A container or listener opens the connection dialog prefilled as a new connection (name from the
container, or "program (port N)"; host `localhost`, TLS Prefer, password auth with Save password off,
and for SQL Server Trust server certificate on, since the image's certificate is self-signed). Saving
selects it and connects, which asks for the password; Cancel leaves the pane on its connection picker.
The draft is never saved with the workspace.

**Persistence.** The pane saves `connectionId`, `queryId`, `divider`, `database` (the toolbar's
choice, absent for the connection's own), and `treeCollapsed` with the workspace (section 7). The
editor's text saves to `queries/<queryId>.sql` (3.7) half a second after typing stops and with the
other pads when the window closes; a restored pane loads it back, and text typed before the file
arrives wins over it. A pad whose file has not loaded never saves, so a failed read cannot
overwrite the file. Results and the tree's expansion are not saved. A restored pane makes one quiet
connect when first shown, whatever its auth: it succeeds with a saved password, one the core
remembers, a token command, `integrated`, or `none`; when a password is needed, Messages says "Name
needs a password; Connect asks for it." and the pane stays unconnected until Connect, which opens
the prompt. A layout keeps the connection id, `database`, and `treeCollapsed` and saves a null
`queryId`, so it opens a fresh query.

**Closing.** Closing the pane disconnects its session and deletes its query file once a pending
save has been cancelled, as for a scratch pad (4.15). Ctrl+W on a pane with text asks first
("Closing Name deletes its query."), and so do closing its tab and replacing it from the kind menu
(4.11). A pane whose file has not loaded counts as having text.
