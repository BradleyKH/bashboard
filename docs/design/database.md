# Database

Section numbers are ids shared across `docs/design/`; [the index](README.md#index) maps each to its file.

The Database pane connects to a saved database and runs SQL from an editor into a results grid.
SQLite is the one engine that opens; the connection record and the engine trait have room for
PostgreSQL, SQL Server, and MySQL, which a connect refuses with "This database engine is not
supported yet." The proposal for the whole feature is
[proposals/database-pane.md](proposals/database-pane.md).

## 3.36 Database (`src-tauri/src/database/`)

`mod.rs` holds the `Session` trait and `open_session`, `types.rs` the wire format and the
connection record, `sqlite.rs` the SQLite engine, and `commands.rs` the Tauri commands and the
state behind them. The page never sends a connection record: `db_connect` takes a connection id
and the core reads the record from `connections.json` (3.7), so a pane can reach only what the
user's own file names.

**Records.** A `ConnectionRecord` has `id`, `name`, `engine` (`postgres`, `sqlserver`, `sqlite`,
or `mysql`), `host`, `port`, `database`, `user`, `path` (SQLite's file), `auth` (`password`,
`integrated`, `tokenCommand`, or `none`), `tokenCommand` (an argument list), `savePassword`, `tls`
(`mode`, `caFile`, `trustServerCertificate`), `readOnly`, `tag` (`none`, `dev`, `test`, or
`prod`), and `color`. It holds no secret. A connect validates the record first: it needs an id and
a name; a SQLite record needs a `path`; any other engine needs a `host`, `tokenCommand` needs a
command, and `integrated` applies only to SQL Server.

**Sessions.** Each pane has at most one session in `DatabaseState`, so a transaction or temp table
carries across the pane's runs. A session is behind the `Session` trait (`run`, `fetch_more`,
`in_transaction`, `interrupter`, `cell_value`, `close`). `run` and `fetch_more` queue their work
and return; the engine reports through an event sink and ends with `done`. A SQLite session owns
its connection on a dedicated `db-sqlite` thread fed by a command queue, because a result that
stopped at the row limit keeps its cursor open between commands and that cursor borrows the
connection. `db_connect` closes any session the pane already had, and `db_disconnect` closes the
pane's session and forgets its runs.

**Run events.** `db_run` streams these over a `Channel`, each a JSON object with a `type` field
and camelCase keys:

| `type` | Fields | Meaning |
| --- | --- | --- |
| `resultStart` | `resultIndex`, `columns` | A result set begins. Each column has `name`, `typeName` (the declared type, empty for an expression), `nullable` (null when the engine does not say), and `json` (a declared `json` or `jsonb` column) |
| `rows` | `resultIndex`, `rows` | Up to 200 rows, sent as they are read so the first rows show at once |
| `resultEnd` | `resultIndex`, `rowCount`, `more` | The result stopped. `rowCount` counts every row read from it so far, across fetches; `more` is set only while its cursor stays open |
| `message` | `text` | Rows affected ("3 rows affected"), a timeout notice |
| `error` | `message`, `code`, `offset` | The script stopped on an error. `code` is the engine's name for it (`SQLITE_CONSTRAINT`); `offset` is null unless the error has a position |
| `done` | `elapsedMs`, `inTransaction`, `cancelled` | The run or fetch ended; always last |

`src/databaseModel.ts` mirrors them, so a field renamed in `types.rs` is a breaking change there.

**Scripts.** A SQLite script is one string that the engine splits into statements. A statement
with result columns is a result set, numbered from 0 in order; one without runs and, when it
changes rows (`INSERT`, `UPDATE`, `DELETE`, `REPLACE`, or `WITH`), sends a "N rows affected"
message. The script stops at its first error, which is streamed, and then `done` arrives.

**The row limit is applied at fetch time.** The page passes `database.rowLimit` as `limit` with
each run and fetch; the core reads that many rows from a result set and then one more to learn
whether any remain, and never rewrites the SQL. When rows remain and the result is the script's
last statement, its cursor stays open, `resultEnd` has `more: true`, and `db_fetch_more` reads up
to `limit` further rows from it. Only the last statement's cursor can stay open, since the next
statement would step the same connection while the cursor waits; a result that hits the limit with
statements after it ends with `more: false` and a message saying only a script's last result can
fetch more. An open cursor closes when any other command reaches the session (the next run, a
disconnect), when its result ends, or after 10 idle minutes. A fetch on a closed cursor answers
with an `error` ("Result N is no longer open; run the query again.") and `done`.

**One open run per pane.** Starting a run drops the pane's earlier runs, so `db_fetch_more` on an
older run id fails with "That result is no longer available." The session keeps the current run's
rows, up to `database.maxRows` per result set (rows past it still stream), for the cell viewer
(`db_cell`); the next run clears them.

**Values.** Each cell is one of `null`, a boolean (no engine emits one yet; the wire format has
it for the others), a number, a string, or a cut value `{ cut, fullLength, binary }`:

- An integer is a number only when its magnitude is at most 2^53, else its decimal string. A real
  is a number when finite, else the string `NaN`, `Infinity`, or `-Infinity`.
- Text over 64 KiB is cut at a character boundary, with `fullLength` in characters. A blob is
  always a cut value: the hex of its first 256 bytes, `binary: true`, and `fullLength` in bytes.
  Text is decoded as UTF-8, lossily.
- The session keeps each cut text and each blob over 256 bytes whole, so `db_cell` returns its
  `{ text, binary }` for the cell viewer, a blob as hex. For any other kept cell, `db_cell` returns
  its value as text, or `text: null` for SQL NULL, and fails ("That value is no longer kept") for
  a cell outside the kept rows.

**Read-only.** `readOnly` opens a SQLite file with `SQLITE_OPEN_READ_ONLY`, so the database
refuses writes, and `SessionInfo.readOnlyEnforced` is true. Otherwise the file opens read-write
without `SQLITE_OPEN_CREATE`, so a mistyped path fails with "The database file ... does not exist"
instead of creating an empty file.

**Errors.** The `offset` of an `error` is in UTF-16 code units into the submitted script, the
indexing a JavaScript string and CodeMirror use. Only an error from preparing a statement has one,
mapped from the byte offset SQLite reports within the unprepared remainder of the script; an error
while stepping a statement has none. An interrupt is not an error: the run ends with `done` and
`cancelled: true`.

**Cancel and timeout.** `db_cancel(runId)` calls the session's interrupter, which interrupts SQLite
only while a run or fetch is in flight, so a late cancel never lands on the next run; an unknown
run id does nothing. With `database.queryTimeoutSeconds` above 0, each run and fetch is watched by
a timer thread: when `done` has not arrived in time it sends the message "The query timed out
after N seconds (database.queryTimeoutSeconds)." and interrupts, and the run ends cancelled. The
message and the events share a lock, so the message always comes before `done`.

**Reconnect.** A session whose queue is closed is marked dropped. The next run reopens it once
with the pane's record and password before running, unless the failed session had a transaction
open, which is reported as an error ("... its uncommitted work is gone. The next run reconnects.")
since the work is lost; if the reopen fails or the run fails again, the error is returned.

**Passwords.** Only `auth: password` connections use one. `db_connect` takes the password from its
`password` argument, else the one typed earlier in this run of the app (kept in memory by
connection id), else the credential store (3.35) under the target `bashboard:db/<id>`, with the
database user as the credential's user name. A password lives in a `Secret`, wiped when dropped,
and is removed from any error text a connect returns. It never goes back to the page, a log,
`connections.json`, or the saved workspace. `db_set_password` stores a password (it refuses an
empty one or one over the store's size limit), forgets any typed copy, and on Linux with no
keyring fails with `credential_store::NEEDS_FILE_PERMISSION` exactly unless called with
`allowFile` or `linux.allowFileCredentials` is on, as forge tokens do. `db_clear_password` forgets
the typed copy and deletes the stored one; the page calls it when a connection is removed.

| Command | Does |
| --- | --- |
| `db_connect(paneId, connectionId, password?) -> SessionInfo` | Opens the pane's session. `SessionInfo` is `serverVersion`, `database` (`main` for SQLite), `readOnlyEnforced`, and `inTransaction` |
| `db_disconnect(paneId)` | Closes the pane's session and drops its runs |
| `db_run(paneId, sql, limit, onEvent) -> runId` | Starts a run; its events arrive on the channel. `limit` is at least 1 |
| `db_cancel(runId)` | Interrupts the run |
| `db_fetch_more(runId, resultIndex, limit)` | Continues a result whose cursor is open; its events arrive on the run's original channel |
| `db_cell(paneId, resultIndex, row, col) -> { text, binary }` | The whole value of a cell of the pane's last run |
| `db_set_password(connectionId, password, allowFile?)`, `db_clear_password(connectionId)` | The credential store, as above |
| `db_pick_file(current?) -> path or null` | The native file picker, filtered to `db`, `sqlite`, `sqlite3`, and `db3` files (with an All files filter), starting in the folder of `current` when it has one; null when cancelled |

`connections_load`, `connections_save`, `query_save`, `query_load`, and `query_delete` are the
workspace commands for the connections file and query pads (3.7).

## 4.33 Database pane (`src/databasePane.ts`)

The pane is `databasePane.ts`, with the editor in `queryEditor.ts` (keys in
`queryEditorModel.ts`), the grid in `resultGrid.ts` (virtualization, selection, and sort in
`resultGridModel.ts`), the cell viewer in `cellViewer.ts`, the connection popup in
`connectionDialog.ts`, the shared connection list in `connectionsStore.ts` (shape and parsing in
`connectionsModel.ts`), the core calls in `databaseApi.ts`, and the pure run state, statement
splitting, and result shaping in `databaseModel.ts`. A Database pane has no folder.

**Opening.** The `openDatabase` action (no default key), the kind menu, and the Launch menu (key
`d`, 4.6) open one. It is not a singleton: each pane holds its own connection, editor text, and
results, so two connections sit side by side, and opening one always makes a new pane.

**Toolbar.** A connection picker, **New**, **Edit**, **Connect** (**Disconnect** while connected),
**Run**, **Cancel**, an "In transaction" indicator while the session reports an open transaction,
and a lock icon while the engine enforces read-only. The picker lists saved connections grouped
under Production, Test, Development, and Other by tag, each group by name, with "Choose a
connection" for none and "Connection not found" when the pane's saved id is not in
`connections.json`. Under the toolbar the editor sits over the results, split by a draggable
divider; the editor's share of the height is clamped from 0.15 to 0.85 and starts at 0.45.

**Connecting.** Choosing a connection connects at once when it needs no password prompt. A
connection needs one when its `auth` is `password` and `savePassword` is off; no field or dialog
takes a password, so such a connection fails with a message saying asking is not supported, and
only connections that use no password (SQLite) connect. A connect or disconnect reports in the
Messages tab ("Connected to Name (main, SQLite 3.x)."). Run connects first when the pane has no
session. Editing the connection while connected says to reconnect for the change to apply. Each
connect and run carries a generation number, so replies from a superseded one are ignored.

**Connection dialog.** **New** and **Edit** open a popup (the hook dialog's frame) with Name, File
and **Browse** (`db_pick_file`; a picked file names an unnamed connection after itself), **Read
only**, **Tag** (none, dev, test, prod), and **Color** with "Use the tag color", then **Test**,
**Cancel**, and **Save**. Only SQLite connections are editable: a hand-written record of another
engine opens with its engine fixed and no file field. Save needs a name and a file. Test connects
through a scratch pane id and reports the server version or the error; the core looks a
connection up by id, so Test saves the draft first, and Cancel puts the stored record back as it
was, or removes a new one. The popup's keys stay out of the workspace keymap, and Escape cancels.

**Connections store.** `connectionsStore` is shared by every pane and the dialog. It loads on
first use, follows `connections://changed` so a hand edit of `connections.json` shows up, and
writes the whole file on each change, putting the old list back when a write fails. Parsing is
lenient: a record without an id, a name, a known engine, or a host (a path for SQLite) is dropped
with a console warning, as is a repeated id; a bad optional field takes its default (the engine's
port, `password` auth or `none` for SQLite, TLS mode `prefer` for a loopback host and `verify`
otherwise, tag `none`). Removing a connection also clears its password.

**Editor.** A CodeMirror 6 editor in the SQLite dialect with line numbers, undo and redo, and Tab
indenting, in the terminal font and the code color scheme (4.22). These keys run in the editor
and do nothing while a run is in flight:

| Key | Does |
| --- | --- |
| Ctrl+Enter (Cmd+Enter on macOS), F5 | Runs the selection, or with none the statement at the cursor |
| Ctrl+Shift+Enter | Runs the whole editor |
| Esc | Cancels the running query; with nothing running it stays CodeMirror's |

The **Run** button runs the whole editor. The statement at the cursor is found by splitting on `;`
outside quotes, `"identifiers"`, backticks, `[brackets]`, comments, and a trigger body between
`BEGIN` and `END`; a cursor just after a `;` belongs to the statement it ends, one past
whitespace to the next, and trailing blank space to the last. App chords still reach the keymap
from the editor, except those a text field keeps (copy, paste, find, go to line, and send input).
An `error` with an offset underlines the word there with a wavy red line (a single character
outside a word), added to the offset of the run's start in the editor and scrolled into view; the
first edit removes it.

**Results.** A tab for each result set ("Result 1", and so on) and a Messages tab. A new run
clears them and shows Messages until the first result starts, then that result. Messages holds the
connect line, notices such as "3 rows affected", errors (with the engine's code in parentheses),
"Query cancelled.", and "Finished in 132 ms." A result tab has a **Grid** and a **JSON** toggle,
per tab. JSON is a read-only CodeMirror view of the rows as an array of objects keyed by column
name (an empty name becomes `columnN`, a repeat gets `_2`, `_3`), parsing the text of a JSON column
when it parses and leaving a cut value as its kept text; it is drawn when first shown and redrawn
only once the result has ended, since redrawing per 200-row batch would cost quadratic time.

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
a run is going); "Running..." or "Fetching..." before a result exists. **Fetch more** appears
while the result's cursor is open and reads the next `database.rowLimit` rows into the same grid.

**Title strip.** The title is the connection's name, "Database" with none. A 3 px band runs along
the top of the strip in the connection's `color` when that is `#rgb` or `#rrggbb` (anything else
could inject CSS through the inline style), else its tag's color: green for `dev`, amber for
`test`, red for `prod`, and no band for `none`. The kind icon is a database glyph on Windows and a
line drawing elsewhere (4.11).

**Persistence.** The pane saves `connectionId`, `queryId`, and `divider` with the workspace
(section 7). The editor's text saves to `queries/<queryId>.sql` (3.7) half a second after typing
stops and with the other pads when the window closes; a restored pane loads it back, and text
typed before the file arrives wins over it. A pad whose file has not loaded never saves, so a
failed read cannot overwrite the file. Results are not saved. A restored pane connects when first
shown if its connection needs no password prompt. A layout keeps the connection id and saves a
null `queryId`, so it opens a fresh query.

**Closing.** Closing the pane disconnects its session and deletes its query file once a pending
save has been cancelled, as for a scratch pad (4.15). Ctrl+W on a pane with text asks first
("Closing Name deletes its query."), and so do closing its tab and replacing it from the kind menu
(4.11). A pane whose file has not loaded counts as having text.
