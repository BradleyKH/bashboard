# Proposal: a Database pane

Status: steps 1 through 6 of the plan (connections and SQLite, the schema tree, PostgreSQL, SQL
Server, export with write confirmations and Fetch all, and discovery) are implemented and
specified in [../database.md](../database.md). MySQL and MariaDB, repo config suggestions, `bb db`,
and streaming an export past `database.maxRows` are proposed.

## Problem

The working set beside a coding agent usually includes a database: the Postgres in a Compose
project, a local SQL Server, an Azure SQL or RDS instance behind a dev environment, or a SQLite
file in the repo. Checking what an agent's migration did, or what a failing test saw, today means
leaving Bashboard for SSMS, DBeaver, DataGrip, or `psql` in a pane. A query scratchpad with a
schema tree and a result grid covers most of those trips.

## Goal

A `database` pane kind that connects to a database, browses its schema, runs queries, and shows
the results as a grid or JSON that can be copied and exported. Connections are saved and reused,
with the password saved in the OS credential store only when the user asks.

Engines, in order: PostgreSQL, SQL Server (local, Azure SQL, and RDS), and SQLite first; MySQL
and MariaDB after. Every engine works on Windows, macOS, and Linux.

Non-goals: editing cells in the grid, table designers, ER diagrams, user and role administration,
query plans, backup and restore, and schema migration tools. Each is a product of its own, and
the agent beside the pane writes the SQL for most of them.

## Where it fits

The pane has no folder, like Containers and Ports: connections belong to the app, not to a
repo, since one database often serves several repos and worktrees, and a remote one serves none.
Unlike Containers and Ports it is not a singleton. Each Database pane holds its own connection
and query text, so a dev and a prod pane can sit side by side, and Open Database always opens a
new one rather than switching to an existing tab.

Repos show up only as places to discover connections: a SQLite file in the Files pane, a database
container in Containers, a database server in Ports, and (later) connection strings in a repo's
config files. Each prefills the connection dialog; none is saved without the user confirming it.

## Design

### Connections (`connections.json`)

A sixth app-owned file beside `settings.json` (data.md section 3.7), read and written whole,
hand-editable, watched, and hot-reloaded as `connections://changed`, with the same `.bak` and
`.corrupt-*` handling as the others. It holds no secrets. Each connection:

| Field | Meaning |
| --- | --- |
| `id` | Stable id, used for the credential target and by panes |
| `name` | Display name |
| `engine` | `postgres`, `sqlserver`, `sqlite`, later `mysql` |
| `host`, `port`, `database`, `user` | The usual; `port` defaults by engine. SQL Server accepts `host\instance` |
| `path` | SQLite only: the database file |
| `auth` | `password`, `integrated` (Windows authentication, SQL Server on Windows), `tokenCommand`, or `none` |
| `tokenCommand` | For `tokenCommand`: an argument list whose first line of output is the password (below) |
| `savePassword` | Whether the password goes to the credential store |
| `tls` | `mode` (`disable`, `prefer`, `require`, `verify`), `caFile`, and `trustServerCertificate` |
| `readOnly` | Open sessions read-only where the engine allows (below) |
| `tag` | `none`, `dev`, `test`, or `prod`, drawn as a colored band on the pane's title strip |
| `color` | Optional color for the band, overriding the tag's |

**Passwords.** A saved password goes to the credential store (ship.md section 3.35) under
`bashboard:db/<id>`, with the database user as the user name, and the Linux file fallback asks
permission as forge tokens do. An unsaved password is asked for on connect and held in the core's
memory until the app quits, so a dropped connection reconnects without asking again. Either way a
password enters the core only from the connection dialog's password field and never goes back to
the page, a log, or an error message, the token rules of section 3.35. Deleting a connection
deletes its credential.

**Token commands.** Cloud sign-in that issues short-lived tokens is one mechanism: a command run
with an argument list (no shell), with a 30-second timeout, whose first output line is used as
the password for that connect. The dialog offers presets:

- **Azure SQL (Microsoft Entra):** `az account get-access-token --resource https://database.windows.net/ --query accessToken -o tsv`,
  sent to SQL Server as an access token rather than a password.
- **Azure Database for PostgreSQL (Microsoft Entra):** the same with
  `--resource https://ossrdbms-aad.database.windows.net`, sent as the password.
- **Amazon RDS IAM (PostgreSQL, MySQL):** `aws rds generate-db-auth-token --hostname <host> --port <port> --username <user> --region <region>`.
  RDS for SQL Server has no IAM authentication; it uses a password or Active Directory.

Any other command works too (`op read`, `pass`, a vault CLI). The command comes only from
`connections.json`, which nothing outside the user's config folder writes. A command that fails
shows its stderr, trimmed, in the pane; the token itself is handled as a password.

**TLS.** `verify` checks the certificate against the platform verifier plus `caFile` when set;
RDS needs `caFile` pointing at Amazon's `global-bundle.pem`, since its CA is not in the OS store.
Loopback hosts default to `prefer`, and every other host to `verify`. `trustServerCertificate`
(SQL Server's name for skipping verification, which a local SQL Server's self-signed certificate
needs) shows a warning beside the checkbox.

### Core (`src-tauri/src/database/`)

One module per engine behind a small trait, on `tauri::async_runtime` (tokio):

| Engine | Crate | Cancel |
| --- | --- | --- |
| PostgreSQL | `tokio-postgres`, TLS through `tokio-postgres-rustls` | `CancelToken`, then close the connection if it has not stopped in 5 s |
| SQL Server | `tiberius` with `rustls`, and `winauth` on Windows | Close the connection; the server rolls back its open transaction |
| SQLite | `rusqlite` with `bundled`, on a blocking thread | `InterruptHandle` |
| MySQL, later | `mysql_async` | `KILL QUERY` from a second connection |

Engine-native crates rather than one abstraction, because a generic client needs dynamic column
types, multiple result sets, server messages (`NOTICE`, `PRINT`), and cancel, which each driver
exposes differently and no common layer exposes fully.

| Command | Does |
| --- | --- |
| `db_connect(paneId, connectionId, password?) -> SessionInfo` | Opens the pane's session; returns server version, current database, and whether read-only took effect |
| `db_disconnect(paneId)` | Closes it (also on pane close) |
| `db_run(paneId, sql, limit, onEvent) -> runId` | Runs a script, streaming events over a `Channel` (below) |
| `db_cancel(runId)` | Cancels per the table above |
| `db_fetch_more(runId, resultIndex, limit)` | Continues a result set that stopped at the limit, while its cursor is still open |
| `db_schema(connectionId, node) -> SchemaNode[]` | One level of the schema tree, on the metadata connection |
| `db_export(runId, resultIndex, format, path)` | Writes a result set the core still holds to a file chosen with the save dialog |
| `db_set_password(connectionId, password)`, `db_clear_password(connectionId)` | The credential store |

**Sessions.** Each pane has one connection, so temp tables, session settings, and transactions
carry across runs in that pane. The schema tree uses a separate metadata connection per saved
connection, shared by every pane on it, opened on demand and closed after 5 idle minutes, so a
long query never blocks browsing. A session that drops is reopened once before the next run,
unless a transaction was open, which is reported as an error instead, since its work is gone.
After each run the core reports whether a transaction is open (SQL Server `@@TRANCOUNT`, the
Postgres transaction status, SQLite's autocommit flag), and the pane shows it.

**Runs.** SQL Server scripts split client side on lines holding only `GO` (optionally with a
count), as `sqlcmd` and SSMS do, and the batches run in order. Every other engine receives the
script as one string. A run streams `resultStart` (columns: name, engine type name, nullability),
`rows` (batches of up to 200 as they arrive, so the first rows show at once), `resultEnd` (row
count, whether more rows remain), `message` (notices, `PRINT`, rows affected), `error` (message,
code, and position or line mapped to the script), and `done` (elapsed time, transaction state).

**The row limit is applied at fetch time, never by rewriting SQL.** The core reads rows until it
has `limit` (default `database.rowLimit`, 1000) from a result set, then stops reading and keeps
the cursor open, so Fetch more continues it and the next run (or a 10-minute idle) closes it.
Rewriting the query with `TOP` or `LIMIT` breaks on CTEs, multiple statements, `ORDER BY`
placement, and dialect differences; stopping the read works the same everywhere. Fetch all reads
up to `database.maxRows` (100,000), the most the page holds.

**Values.** Each cell crosses to the page as JSON: `null`, booleans, numbers that fit a double
exactly, and strings for everything else (big integers, decimals and money at full precision,
dates and times in ISO 8601, UUIDs). JSON and JSONB columns arrive as text and are marked
`json`. Binary arrives as hex, cut to its first 256 bytes, marked with its full length. A text
value longer than 64 KiB is cut and marked; the full value is fetched on demand for the cell
viewer. The core keeps the last run's result sets per pane for export and the cell viewer, and
drops them on the next run.

**Read-only.** SQLite opens the file with `SQLITE_OPEN_READONLY`, a real guarantee. Postgres sets
`default_transaction_read_only = on` for the session, which stops accidental writes but which a
query can switch off. SQL Server has no session-level read-only mode, so `readOnly` there means
every write is confirmed (below) and the connection dialog suggests a login with read-only
rights; `SessionInfo` reports which applies, and the pane's title strip shows a lock only when the
engine enforces it.

### Front end

`databasePane.ts` (the pane), with `databaseModel.ts` (pure: statement classification, `GO`
splitting for the editor's run-at-cursor, result shaping, export formatting), `schemaTree.ts`,
`resultGrid.ts`, `connectionDialog.ts`, and `connectionsStore.ts` beside it, one class or module
per file as elsewhere.

**Layout.** A toolbar (connection picker, database picker, Connect or Disconnect, Run, Cancel,
the transaction indicator, the read-only lock), then the schema tree on the left, collapsible,
and on the right the editor over the results, split by a draggable divider. Narrow panes collapse
the tree to a button.

**Connection picker.** Lists saved connections grouped by tag, with New connection and Edit. The
connection dialog edits every field above, has Test (connects and disconnects, reporting the
server version or the error), and on save asks for the password only when `auth` is `password`.

**Schema tree.** Loaded lazily, one level per expand, from each engine's catalog
(`pg_catalog`, `sys`, `sqlite_schema` and `pragma_table_info`):

- Postgres: databases, schemas, then Tables, Views, Materialized views, and Functions, each table
  expanding to columns (name, type, nullability, primary key marked) and indexes. Picking another
  database reconnects the pane, since a Postgres connection serves one database.
- SQL Server: databases (switching runs `USE`), schemas, then Tables, Views, and Procedures, with
  columns and indexes the same way.
- SQLite: Tables, Views, and Indexes; attached databases as siblings.

A filter box above the tree matches names at loaded levels. A table's context menu offers Select
top 1000 (generated per dialect, `SELECT TOP (1000) * FROM [s].[t]` or
`SELECT * FROM "s"."t" LIMIT 1000`, inserted into the editor and run), Count rows, Copy name,
Insert name at cursor, and Refresh. Double-click inserts the quoted name at the cursor. Loaded
schema feeds the editor's autocomplete.

**Editor.** CodeMirror 6 with `@codemirror/lang-sql` (already a dependency), in the engine's
dialect (`PostgreSQL`, `MSSQL`, `SQLite`, `MySQL`), with schema-aware completion for the loaded
tables and columns. Ctrl+Enter, and F5 for SSMS habits, run the selection, or with none the
statement or `GO` batch around the cursor; Ctrl+Shift+Enter runs the whole editor. Esc while
running cancels. These keys belong to the pane while the editor has focus (keys.md section 4.5,
through `textFieldOwns`), and Ctrl+Enter and F5 join the keyboard checklist in
`docs/development.md`. An error with a position underlines it in the editor.

**Confirming writes.** Before running, `databaseModel.ts` classifies each statement by its first
keyword after comments and CTEs. It asks first for `UPDATE` or `DELETE` without `WHERE`, `DROP`,
`TRUNCATE`, and `ALTER` on any connection, and for any write on a `prod`-tagged or SQL Server
`readOnly` connection, naming the statements and the connection. The classifier is a seatbelt,
not a parser, and the dialog says the same.

**Results.** A tab per result set, plus Messages (notices, rows affected, timing, errors). Each
result tab switches between Grid and JSON.

- **Grid:** virtualized rows and columns, so 100,000 rows stay smooth. Headers show the column
  name and type, resize by dragging, and sort the fetched rows on click, labeled "sorted
  locally". `NULL` is styled apart from an empty string, numbers align right, and long values are
  cut with an ellipsis. Click selects a cell, drag or Shift+click a range, and Ctrl+C copies the
  range as tab-separated text (which pastes into a spreadsheet), with headers on Ctrl+Shift+C.
  Double-click or Enter opens the cell viewer: the full value, pretty-printed when JSON, with
  Copy.
- **JSON:** the result set as an array of objects in a read-only CodeMirror view.
- **Footer:** "1,000 rows, more available · 132 ms", with Fetch more, Fetch all, and Export.
- **Export:** CSV, JSON, Markdown, and SQL `INSERT` statements, to the clipboard or to a file.
  Markdown is the format for pasting into an agent's prompt; clipboard exports over 1,000 rows
  ask first.

**Restore and layouts.** A pane saves its connection id, current database, editor text (as a
scratch pad's text is saved, under `queries/<id>.sql`, data.md section 3.7), divider position,
and whether the tree is collapsed. Results are not saved. A restored pane connects when first
shown, if its credentials need no prompt (a saved password, `integrated`, a token command, or
`none`); otherwise it shows Connect. Layouts save the connection and an empty editor.

### Discovery

- **Files pane:** a `.db`, `.sqlite`, `.sqlite3`, or `.db3` file offers Open in Database, which
  opens a pane on it, creating a connection named after the file if none exists for that path.
  Dropping such a file on a Database pane does the same.
- **Containers pane:** a container whose image is `postgres`, `mcr.microsoft.com/mssql/server`,
  `mysql`, or `mariadb` (any tag or registry prefix) with a published port offers Open in
  Database, prefilled with `localhost`, the port, and the image's default user
  (`POSTGRES_USER` or `postgres`, `sa`, `root`), reading `POSTGRES_DB` from the container's
  environment when `inspect` shows it.
- **Ports pane:** a row whose program is `postgres`, `sqlservr`, `mysqld`, or `mariadbd` offers
  the same, prefilled with the port.
- **Repo config, later:** in the connection dialog, Suggestions from the Launch repo's `.env`
  (`DATABASE_URL` and the like), `appsettings*.json` `ConnectionStrings`, and Compose files.
  Passwords found there are never copied in.

### Agent access (`bb db`), later

`bb db list` and `bb db query <connection> "<sql>" [--format json|csv|md] [--limit n]` over
`POST /cli`, so an agent in another pane can query through a saved connection without ever
holding its password. Only connections with `agentAccess: true` answer, which the connection
dialog sets with a warning; each runs on its own session, read-only where the engine enforces it,
and on SQL Server refuses statements the classifier counts as writes. Results are capped at the
row limit. Section 9 of the README gains a bullet for the path.

### Settings

| Field | Default | Meaning |
| --- | --- | --- |
| `database.rowLimit` | 1000 | Rows fetched per result set before stopping |
| `database.maxRows` | 100000 | The most Fetch all reads |
| `database.queryTimeoutSeconds` | 0 | 0 for none; otherwise the run is cancelled after this long |
| `database.confirmWrites` | `true` | The write confirmations above; `prod` connections confirm regardless |

### Keybinding actions

`openDatabase` (opens a Database pane as a split, no default chord), added through the steps in
AGENTS.md. The pane's own keys are above.

## Security

- Passwords and tokens follow section 3.35 exactly: credential store or core memory, never the
  page, logs, errors, `connections.json`, or a saved workspace.
- Token commands run without a shell, from a file only the user's config folder holds.
- `verify` is the default TLS mode for any host that is not loopback, and skipping verification
  is a visible, per-connection choice.
- Query results can hold anything. They render as text in the grid and in CodeMirror, never as
  HTML, and exports go only where the save dialog says.
- `bb db` is off per connection until the user turns it on.

## Risks

- **Binary size.** Three driver stacks plus a bundled SQLite add several MB to the installer.
  Measure on the first build; the engines could become cargo features if it matters.
- **Cancel on SQL Server.** `tiberius` has no attention (cancel) packet, so cancel closes the
  connection, losing the session's temp tables and settings. The pane says so after a cancel.
- **Catalog differences.** Postgres versions, Azure SQL against on-premises SQL Server, and
  managed services each hide or rename catalog pieces. Each schema query treats missing columns
  as absent, so a tree level degrades rather than fails, and live `#[ignore]` tests run against
  containers by hand.
- **Scope creep.** Grid editing, plan views, and admin screens are the usual next asks. The
  non-goals above stand until a separate proposal argues otherwise.

## Plan

Each step ships on its own behind the kind menu.

1. **Connections and SQLite.** `connections.json`, the connection dialog, the credential target,
   and the core trait with the SQLite engine; the pane with editor, run, cancel, grid, JSON view,
   Messages, and restore. SQLite first because it needs no server to test against.
2. **Schema tree and completion,** for SQLite, then each engine as it lands.
3. **PostgreSQL,** with TLS, token commands, and the Azure and RDS presets.
4. **SQL Server,** with `GO` splitting, Windows authentication, Entra access tokens, and
   `trustServerCertificate`.
5. **Export, write confirmations, and Fetch more and Fetch all.**
6. **Discovery** from Files, Containers, and Ports.

Steps 1 through 6 are the first release. After it: MySQL and MariaDB, repo config suggestions,
`bb db`, and streaming an export of a whole result set straight to a file past `maxRows`.
