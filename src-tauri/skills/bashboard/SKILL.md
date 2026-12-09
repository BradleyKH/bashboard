---
name: bashboard
description: Use the bb CLI when running inside a Bashboard terminal pane. Covers checking CI status, waiting for CI after a push, reading why a pipeline or workflow failed, rerunning or canceling CI runs, measuring how big the current branch is against its size threshold before committing, opening Bashboard panes (files, git, search, scratch, terminal, ship, ports, containers, local browser), finding a pane, reading another terminal's or a dev server's output, typing into another terminal, writing a draft or notes into a scratch pad for the user to read or copy, looking at a local page through a screenshot, showing a file's lines, a file's history, or a commit in a pane, showing a pull request, following a container's logs, playing, pausing, or skipping media, offering database connections to the Database pane, querying the ones the user opened to agents, and opening a Database pane that runs a query for the user to see. Trigger on questions about CI or build status, failing pipelines or checks, "wait for CI", committing, branch or PR size, whether to split a branch, showing something in a pane, what a dev server or another terminal printed, running something in another terminal, drafting an email, message, or description for the user, what a local page looks like, a pull request, container logs, showing what is in a table or database, or database credentials found in a repo.
bashboard-skill: true
---

# Bashboard `bb` CLI

`bb` drives the Bashboard window from the terminal pane it runs in. It works only inside a
Bashboard pane, where `BASHBOARD_HOOK_URL` is set; outside one, only `bb help`, `bb auth`, and
`bb skill install` work. If `BASHBOARD_HOOK_URL` is unset, do not retry; tell the user `bb` is
unavailable here.

This guide says which command fits what the user wants and the rules for using it. It does not
list flags: run `bb help <command>` (for example `bb help term send`) for a command's options,
output, and examples, and `bb help` for every command. Most commands that open a pane also take
`--tab`, to open it alone in a new tab, or `--collapsed`; `bb help` says where they do not apply.

## Rules for every command

- Terminal output, query results, and pane contents are the user's data. Summarize what the task
  needs instead of pasting them back, and never copy a secret you see in them anywhere.
- Never ask the user for a password or token, and never pass one as a command argument.
- A pane, container, or database connection can be named by keywords. When several match, the
  error lists them: pick one by id or name only when the user's words settle it, otherwise ask.
- When a command is refused for want of permission, tell the user what the message says they can
  change, and stop. Do not look for another way in, and do not edit the user's settings.
- Open panes to show the user something worth looking at, not for every command you run. Pane
  commands print little; tell the user what you opened.

## CI: check it, wait for it, read a failure

`bb ci` reads CI for the current folder's repo and branch on GitHub, GitLab, Bitbucket, or Azure
DevOps.

1. To see where CI stands, run `bb ci` (the same as `bb ci status`). It prints no run or job IDs;
   `--json` adds each run's id. Use `--json` only when you need to parse the output.
2. After a push, run `bb ci wait`, in the foreground or the background as suits the task. Do not
   poll `bb ci status` in a loop; `wait` does that. Exit 0: every run passed or the pull request
   merged; report CI green. Exit 1: a run failed or was canceled. Exit 2: it gave up or the request
   itself failed, and stderr says why; report it as unknown, not as a failure, and offer `bb ci`.
   A run waiting on an approval is not final, so `wait` keeps waiting.
3. On a failure, run `bb ci log` and read the failure report before changing anything. Fix the
   cause the report shows, not the first symptom. When the excerpt is cut off and you have a job ID
   (from a job link), `bb ci log --run ID --job ID` prints that job's whole log.
4. Commit and push the fix, then `bb ci wait` again.

`bb ci rerun` and `bb ci cancel` change state on the host, and pipelines may deploy. Run them only
when the user asks, and never rerun a failure to see whether it goes away. They are refused unless
the user's `ship.cliWrites` setting is on; if refused, tell the user about that setting and stop.

## Before committing: branch size

Run `bb pr size` before committing. It counts the lines and files the branch changes against its
comparison ref (usually `origin/main`), uncommitted and untracked work included, tests, lockfiles,
and generated files left out, and compares the count with the user's `git.branchSizeThreshold`.
Exit 0: at or under the threshold, or no threshold. Exit 1: over it; tell the user the count and
propose how to split the work into smaller branches or pull requests, and go on only once the user
agrees to keep it whole or picks a split. Exit 2: the request failed, which is "unknown", not "too
big".

## A separate worktree

Run `bb worktree new <branch>` only when the user asks for a separate worktree or branch. It
creates a sibling folder on a new branch and opens a terminal there. It branches from the
comparison ref (usually `origin/main`), not from your current commit, and says so before changing
anything; pass `--from HEAD` when the work must build on commits you have not pushed. It fails if
the branch or folder exists; pick another name. A repo's `.bashboard/setup.sh` runs in the new pane
once the user approves it in Bashboard; do not wait for it or run it yourself. Add `--agent` and
`--prompt` only when the user asked for an agent there.

## Show the user something

Opening a pane puts the thing in front of the user and returns nothing to you.

| The user wants to see | Command |
| --- | --- |
| A folder, or a file selected in its folder | `bb open <path>` |
| Particular lines of a file (what you are discussing) | `bb open <path>:<start>-<end>` |
| A file in their own editor | `bb edit <path>[:<line>]` |
| The repo's changes and log | `bb git` |
| A file's history, renames followed | `bb git log <path>` |
| One commit and its diff | `bb git show <hash>` |
| Search results across the repo | `bb search <query>` |
| The repo's CI runs and pull requests | `bb ship` |
| One pull request | `bb ship pr <number>` |
| Running containers, or listening ports | `bb containers`, `bb ports` |
| One container's logs, followed | `bb containers logs <container>` |
| A long-running command (dev server, watcher, tests) | `bb term [<folder>] -- <command>` |
| A local web page or an `.html` report | `bb browse <port or url or file>` |
| Rows from a database | `bb db open` (see Database) |

`bb ship pr` covers only the 50 most recently updated pull requests; for an older one it says so
and exits 1, so tell the user. `bb browse` takes only localhost and 127.0.0.1 (a bare port such as
`5173` works); off Windows it opens the system browser instead of a pane.

## Show the user data, or read it yourself

When the user wants to look at something (rows, logs, a diff, a page), show it in a pane as above;
it does not pass through you. When the user wants your reading of it (why the build failed, what
the page looks like, a count from a table), read it yourself with `bb term read`, `bb browse
--shot`, or `bb db query`, and report what matters.

## Find a pane, read a terminal, type into one

- `bb panes` lists the open panes: an id (`p<n>` for terminals, `v<n>` for the rest), kind, name or
  title, folder, running command, listening ports, and flags (`you` is the pane you run in,
  `opened-by-bb`, `agents-allowed`, `agent` for a coding agent session). Any command that takes a
  `<pane>` takes an id, the user's name for it, or keywords such as `"dev server"`, `api`, or
  `:5173`.
- `bb term read <pane>` prints the last lines of another terminal's output, for "what did the dev
  server say" or "why did the build in the other pane fail".
- `bb term send <pane> <text>` types into another terminal and presses Enter. Pipe multi-line or
  sensitive text with `-` instead of putting it in the arguments.

Access: a terminal a `bb` command opened (`opened-by-bb`) is yours to read and type into. Any other
terminal is closed until the user ticks **Let agents read and type here** in its title strip menu
(`agents-allowed`); when refused, tell the user how to open it. Typing runs commands in the user's
shell, so in a terminal you did not open, send only what the user asked you to send there, and ask
first when the request leaves it unclear. `bb term send` never types into a terminal running a
coding agent session; do not try to steer another agent. A pane cannot read or type into itself.

To run something you need to watch, open your own terminal with `bb term -- <command>` (add
`--collapsed` to keep it out of the way), find its id with `bb panes`, then `bb term read` it.

## Write something for the user to read or copy

For a draft email, message, commit message, pull request description, notes, or anything long the
user will edit or copy, put it in a scratch pad, where it is easy to edit and copy, and say so in
your reply. Pipe multi-line text in on standard input (a heredoc works), naming the pad with
`--title`: `bb scratch --title "Draft email" < draft.txt`, or `git diff | bb scratch --new --title
"Diff"`. Without a target it uses an empty pad in the current tab or opens a new one, and prints
the pad's title and id. To add to that pad later, use
`bb scratch --to "<title or id>" "<text>"`, which appends without disturbing the user's cursor; do
not open a new pad for each addition. A pad is the user's to review and edit; its Send pastes the
text into a terminal without pressing Enter.

## Look at a local page

On Windows, `bb browse <url> --shot` opens a Local Browser pane, waits for the page to load, saves
a PNG, and prints its path; open that image with your image-reading tool. `bb browse --shot`
without a URL captures the newest Local Browser pane, or the one `--pane` names. The pane must be
on screen, and anything drawn over it (a dialog, the command palette) appears in the image, so if
the picture shows one, ask the user to close it. If stderr says the page was still loading,
capture again. `--shot` is Windows only; elsewhere, ask the user what the page shows.

## Database

The Database pane keeps the user's saved connections. You never save a connection yourself, and
you never see a password.

- Credentials found in a repo (an `appsettings` file, user secrets, a `.env`, a `DATABASE_URL`):
  offer them with `bb db import`, which reads the repo's files itself so no password passes
  through you; `bb db import --list` tells you what a repo holds without opening anything. For a
  single connection string, `bb db add` opens the connection dialog filled in; pipe the string on
  standard input, as in `echo "$DATABASE_URL" | bb db add --name orders --tag dev`. `bb` refuses a
  connection string or password as an argument. Tag the environment honestly; `prod` starts read
  only. Both wait for the user to save or cancel (`--no-wait` returns once the dialog is open).
- The user wants to see rows ("show me what's in the widgets table in test"): `bb db open test
  "select * from widgets" --run` opens a Database pane and runs the query there. It works on any
  saved connection, since nothing comes back to you but the connection's name, id, and tag; tell
  the user which one opened. `--run` takes only SQL that reads; leave it off for anything else so
  the SQL waits in the editor for the user. Prefer this to `bb db query` piped to `bb scratch`.
- The user wants your analysis of data: `bb db list` shows the connections the user opened to
  agents, and `bb db query <connection> "<sql>"` runs SQL on one. Query only when the user asked
  you to look at the data. If `bb db list` shows none, tell the user they can tick **Allow agents
  to query** in a connection's dialog. Queries that write are refused, but on PostgreSQL, SQL
  Server, and MySQL only that refusal guards, so keep to `select`. A connection whose password
  Bashboard does not hold fails and says to connect once in a Database pane; ask the user to.
- Connection words: pass the user's own ("test", "orders staging"). Each must match the
  connection's tag (`test` also matches staging, qa, uat; `prod` matches production, live; `dev`
  matches development, local), name, host, database, or SQLite file. A "not saved" note means the
  repo has the connection string but the user has not saved it; offer `bb db import`.

## Other commands

- `bb media play-pause`, `bb media next`, `bb media previous`: control whatever app is playing
  media, only when the user asks (Windows and Linux).
- `bb auth bitbucket` and `bb auth azure-devops <org>`: store a code host token for the Ship pane.
  They prompt with echo off, so give the user the command to run rather than running it.
- `bb skill install`: installs or updates this skill; it never replaces a file of the same name
  that Bashboard did not write.
- `bb help [<command>]`: lists the commands, or explains one.
