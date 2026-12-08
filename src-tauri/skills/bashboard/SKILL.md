---
name: bashboard
description: Use the bb CLI when running inside a Bashboard terminal pane. Covers checking CI status, waiting for CI after a push, reading why a pipeline or workflow failed, rerunning or canceling CI runs, measuring how big the current branch is against its size threshold before committing, opening Bashboard panes (files, git, search, scratch, terminal, ship, ports, containers, local browser), offering database connections to the Database pane, querying the ones the user opened to agents, and opening a Database pane that runs a query for the user to see. Trigger on questions about CI or build status, failing pipelines or checks, "wait for CI", committing, branch or PR size, whether to split a branch, showing something in a pane, showing what is in a table or database, or database credentials found in a repo.
bashboard-skill: true
---

# Bashboard `bb` CLI

`bb` drives the Bashboard pane it runs in. It only works inside a Bashboard pane, where
`BASHBOARD_HOOK_URL` is set. Outside one it fails, except `bb help`, `bb auth ...`, and
`bb skill install`, which also work in any terminal. If `BASHBOARD_HOOK_URL` is unset, do not
retry; tell the user `bb` is unavailable here.

## CI commands

`bb ci` works on GitHub, GitLab, Bitbucket, and Azure DevOps. It uses the repo of the current
folder and the current branch unless `--branch` says otherwise.

- `bb ci [status] [--branch B] [--json]`: prints the repo, branch, short SHA, one line per run
  (status, name, duration, link), and the PR line. Exit 0 unless the request fails (exit 1).
  `--branch` and `--json` work on every `bb ci` command, and `--flag=value` works too.
- `bb ci wait [--branch B] [--interval SECS] [--timeout DUR] [--json]`: polls status and prints
  one line per status change. `--interval` defaults to 30 seconds and is raised to 10 if lower;
  `--timeout` defaults to 30m and takes `90`, `90s`, `30m`, `1h`, or `1h30m`.
- `bb ci log [--run ID] [--job ID]`: without `--job`, prints a failure report (failed jobs, failed
  steps, links, and a log excerpt starting near the first real error) for `--run`, or for the
  newest failed run when `--run` is omitted; with no failed run it prints "No failed run on
  BRANCH." and exits 1. With `--job`, which needs `--run`, it prints that job's full log.
- `bb ci rerun [--failed] [--run ID]`: reruns a run, or only its failed jobs with `--failed`.
  Azure DevOps can only rerun failed jobs, so it needs `--failed`; Bitbucket cannot use it.
- `bb ci cancel [--run ID]`: cancels a run.
- `bb skill install`: writes this skill to `~/.claude/skills/bashboard/SKILL.md` under `HOME`
  (else `USERPROFILE`). It says "already up to date" when the file is identical, and refuses
  (exit 1) to replace a file whose front matter lacks `bashboard-skill: true`.

### `bb ci wait` exit codes

- 0: every run on the head SHA is final and none failed, or the PR merged.
- 1: a final run failed or was cancelled.
- 2: it gave up: the timeout passed, no run appeared on the head SHA within 5 minutes (the
  clock restarts if a push changes the head SHA), 8 consecutive reads failed (only an
  unreachable Bashboard or a host error counts), or the PR was closed without merging. It also
  exits 2 when the request itself is refused or invalid: bad arguments, not in a pane, a bad
  token, no live pane, or a 400 or 404 answer. The message on stderr says which.

Exit 2 means "unknown", not "failed". Report it as such; do not treat it as a CI failure. A run
that waits on a person (an approval) is not final, so `wait` keeps waiting for it.

### Workflow

1. After a push, run `bb ci wait`. Run it in the foreground or background as suits the task, and
   keep going with other work if it runs in the background. Do not poll `bb ci status` in a loop
   yourself; `wait` already does that.
2. On exit 0, report CI as green. On exit 2, say why it gave up and offer `bb ci status`.
3. On exit 1, run `bb ci log` and read the failure report before changing anything. Fix the
   cause the report shows, not the first symptom. If the excerpt is cut off or unclear, read the
   whole job with `bb ci log --run ID --job ID`. `bb ci status` prints no IDs (`--json` adds
   each run's `id`) and `bb` never lists job IDs, so use this only when you have a job ID, such
   as from a job link.
4. Commit and push the fix, then `bb ci wait` again.

Use `--json` when you need to parse the output; otherwise the plain output is easier to read.

### Rerun and cancel need permission

`bb ci rerun` and `bb ci cancel` change state on the remote host. They are refused unless the
user's `ship.cliWrites` setting is on, and the error names that setting. Run them only when the
user asks. If one is refused, tell the user about `ship.cliWrites` and stop; do not try to work
around it, and do not edit the user's settings yourself. Do not rerun a failure to see whether it
goes away without the user's say-so; read the log first.

## Branch size

`bb pr size [--json]` counts the lines and files the current branch changes against its
comparison ref (usually `origin/main`), including uncommitted and untracked work, leaving out
tests, lockfiles, and generated files. It prints one line with the count, the comparison ref, and the user's
`git.branchSizeThreshold`. Exit 0: at or under the threshold, the threshold is off (0), or there
is no comparison ref. Exit 1: over the threshold. Exit 2: the request failed (not in a pane, not
in a git repo); the message on stderr says why.

Run `bb pr size` before committing. On exit 1, tell the user the branch is over the threshold,
give the count, and propose how to split the work into smaller branches or PRs before you
continue; go on only once the user agrees to keep it whole or picks a split. Exit 2 is "unknown",
not "too big".

## New worktree

`bb worktree new <branch> [--from <ref>] [--agent <id>] [--prompt <text>]` creates a git worktree
on a new branch and opens a terminal in it next to your pane. Run it only when the user asks for
a separate worktree or branch.

- It fetches first, then branches from the repo's comparison ref (usually `origin/main`), not
  from your current commit. Before changing anything it prints
  `Branching <branch> from <ref> (<sha>); pass --from HEAD to branch from your current commit`.
  When the work must build on commits you have not pushed, pass `--from HEAD`; the hint is left
  out when `--from` is given.
- The folder is a sibling of the main worktree, named `<repo>-<branch>`. The command fails if the
  branch or the folder already exists, and the message says so; pick another name.
- Files listed in `.worktreeinclude` (such as `.env`) are copied in; it prints each one, plus any
  warning.
- If the repo has `.bashboard/setup.sh`, it runs visibly in the new pane, not in your shell, and
  `bb worktree new` returns before it finishes. The user approves a script the first time and
  whenever it changes; until then it prints `Approve the setup script in Bashboard to run it.`
  Do not wait for setup or try to run the script yourself.
- `--agent <id>` starts that agent in the new pane after setup succeeds, and `--prompt` is its
  first message (it needs `--agent`). Skip both unless the user asked for them.

## Database

The Database pane keeps the user's saved connections. `bb db` has two jobs: offering a connection
to the user, and querying the connections the user opened to agents. You never save a connection
yourself, and you never see a password.

- `bb db add [--name n] [--tag dev|test|prod] [--engine postgres|sqlserver|mysql] [--save-password]
  [--no-wait]`: when you find database credentials in a repo (an `appsettings` file, user secrets,
  a `.env`, a `DATABASE_URL`), offer them with this. It opens the connection dialog in Bashboard,
  filled in, and waits for the user to save or cancel. Pipe the connection string on standard
  input: `echo "$DATABASE_URL" | bb db add --name orders --tag dev`. Never pass a connection
  string or a password as an argument; `bb` refuses, since it would sit in the process list and
  the shell's history. With `--host`, `--port`, `--database`, `--user`, or `--path` (SQLite) the
  connection is built from those and `--password-stdin` reads the password alone from standard
  input. Without `--engine`, a host means PostgreSQL and the dialog says the engine was guessed, so
  pass `--engine sqlserver` for SQL Server or `--engine mysql` for MySQL and MariaDB. It prints `Saved <name> (<id>)`, or exits 1 with
  `cancelled` when the user declined; `--no-wait` returns once the dialog is open. Tag the
  environment honestly: a `prod` connection starts read only.
- `bb db import [path] [--list] [--no-wait]`: scans the repo of the current folder (or `path`) for
  connection strings and offers them in a list for the user to pick from. Bashboard reads the
  files itself, so no password passes through you. `bb db import --list` prints one line per
  candidate (name, engine, host, database, source file, tag, and `(password found)`, never the
  password) and opens nothing; use it to tell the user what a repo holds before offering anything.
  "No candidates found" means the repo has none.
- `bb db list`: the connections the user opened to agents (name, id, engine, tag). It shows no
  others, and "No connections" means none is open to you; tell the user they can tick **Allow
  agents to query** in a connection's dialog, and do not look for another way in.
- `bb db query <connection> "<sql>" [--format md|csv|json] [--limit n]`: run SQL on one of those,
  only when the user has asked you to look at the data or opened the connection for that purpose.
  `<connection>` is a name, an id, or words that describe it, as for `bb db open` below. Each query reads only: a script that writes is refused, and so are `SET`,
  `BEGIN`, `COMMIT`, `DO`, `CALL`, `set_config`, and `U&` escapes on PostgreSQL, and `SET`,
  `START`, `BEGIN`, `COMMIT`, `ROLLBACK`, `CALL`, `PREPARE`, and `EXECUTE` on MySQL. SQLite is
  read only in the engine; on PostgreSQL, SQL Server, and MySQL only the refusal guards, so keep
  to `select`.
  Results stop at the row limit (a note on standard error says so; narrow the query or pass a
  lower `--limit`). If the database returns an error, it is the output and the exit code is 1.
  `--` ends the options, for SQL that starts with a dash. A connection whose password Bashboard
  does not hold fails and says to connect to it once in a Database pane; ask the user to, and
  never ask for the password.
- `bb db open <connection> ["<sql>"] [--run] [--tab|--collapsed]`: when the user wants to *see*
  data ("show me what's in the widgets table in test"), open a Database pane on the connection with
  the SQL in its editor, and pass `--run` to run it there: `bb db open test "select * from widgets"
  --run`. It works on any saved connection, agent access or not, because the results go to the
  user's pane and nothing comes back to you but `Opened <name> (<id>, tag <tag>)`; tell the user
  which connection opened. `--run` takes only SQL that reads, refused as `bb db query` refuses it;
  for anything else, leave off `--run` so the SQL waits in the editor for the user. Prefer this over
  `bb db query` piped to `bb scratch` whenever the user asked to see rows rather than for your
  analysis of them.
  For `<connection>`, pass the user's own words ("test", "orders staging"): each word must match
  the connection's tag (`test` also matches staging, qa, uat; `prod` matches production, live;
  `dev` matches development, local), its name, host, database, or SQLite file name, and ties go to
  the connections the current repo's config files point at. If several still match, the error
  lists them; pick by name or id only when the user's words make the choice clear, and otherwise
  ask which one. A "not saved" note means the repo has the connection string but the user has not
  saved it; offer `bb db import`.

Treat query results as the user's data: summarize what is needed rather than pasting whole tables.

## Pane commands

These open or show a pane next to the one you are running in. Each prints little; the effect is
visible to the user. Relative paths resolve against the folder `bb` runs in.

- `bb open <path>`: show a folder in the Files pane, or a file's folder with it selected.
- `bb edit <path>[:<line>]`: open a file or folder in the user's preferred editor, optionally at
  a line.
- `bb git`: open the Git pane for this folder's repo.
- `bb search [<query>]`: open a Search pane, with the query filled in when given.
- `bb scratch [<text>]`: open a scratch pad with the text, or with piped standard input (up to 1
  MiB), e.g. `git diff | bb scratch`.
- `bb term [<folder>] [-- <command>]`: open a terminal here or in another folder. Words after
  `--` are typed into the new shell as one line followed by Enter, in that shell's syntax.
- `bb ship`: show this folder's repo in the Ship pane (the Overview outside a repo).
- `bb ports`, `bb containers`: show the Ports or Containers pane.
- `bb browse [<url>]`: on Windows, open a Local Browser pane; on macOS and Linux, open the system
  browser. Only localhost and 127.0.0.1 are allowed; a bare port such as `5173` works. On
  Windows it also opens a local `.html` or `.htm` file, such as a generated report.
- `bb auth bitbucket` and `bb auth azure-devops <org>`: store a token for the Ship pane. They
  prompt the user with echo off, so leave these to the user.
- `bb help`: list the commands.

Two options go anywhere in a pane command: `--collapsed` opens the new pane collapsed, and
`--tab` (or `-t`) opens it alone in a new tab. They cannot be combined, and `bb ship`, `bb ports`,
and `bb containers` ignore `--collapsed`. `--` ends the options, so
`bb search -- --collapsed` searches for that text.

Use panes to show the user something worth looking at (a diff, a log excerpt, a dev server), not
for every command you run.
