# Pane CLI, install, updates, and the app dialog

Section numbers are ids shared across `docs/design/`; [the index](README.md#index) maps each to its file.

## 3.13 Pane CLI (`bb`)

`bb` lets a shell in a pane drive the app: open a file in a Files pane, pipe output into a
scratch pad, open the Git pane. It is a small console binary (`src-tauri/src/bin/bb.rs`), a
second `[[bin]]` of the Tauri crate that the installer places beside `bashboard.exe`, so it
works the same from Git Bash, PowerShell, and Command Prompt. The core finds it beside
`current_exe()` and puts that folder first on every pane's `PATH` (3.1); Git Bash's login
profile then puts its own folders ahead of it, which is harmless since none holds a `bb`.

On Linux, `/usr/bin/bb` would collide with Babashka's `bb`, so the `.deb` and `.rpm` put both
binaries in `/usr/lib/bashboard` with `/usr/bin/bashboard` a symlink to the app. `current_exe()`
reads `/proc/self/exe`, which names the symlink's target, so the pane `PATH` gains
`/usr/lib/bashboard` and never `/usr/bin`. Tauri's bundler can only add files, not move them,
so `scripts/linux/relayout-packages.sh` rewrites the `.deb` and `.rpm` it builds into that
layout, each from its own payload: the bundler patches the binary with the package type the
updater reads, so the two binaries differ. The `.rpm` keeps the bundler's soname requirements
(`libwebkit2gtk-4.1.so.0`, `libgtk-3.so.0`). The Arch package
(`scripts/linux/build-arch-package.sh`, from `scripts/linux/arch/PKGBUILD`) repackages the
relaid-out `.rpm`'s payload, so it has the same layout and the `.rpm`'s binary (3.16 says how it
still updates with pacman), adds the MIT license under `/usr/share/licenses`, and declares the Arch names of the
libraries the binary links. The AppImage keeps both in its own `usr/bin`, which is on no `PATH`
outside it.

| Command | Does |
| --- | --- |
| `bb open <path>[:<line>\|:<start>-<end>]` | A folder shows in the tab's Files pane for its repo, or opens one; a file does the same with its folder and selects it (as a pin does, 4.12). A trailing `:<line>` or `:<start>-<end>` marks those lines in the code preview (4.12) |
| `bb edit <path>[:<line>]` | Opens the file in the preferred editor (3.12) |
| `bb git` | The Git pane for the working directory's repo, focusing an existing one (4.11) |
| `bb git log <path>` | The Git pane with its commit list narrowed to one file's history, renames followed (4.13) |
| `bb git show <hash>` | The Git pane with that commit selected and its diff showing (4.13) |
| `bb search [<query>]` | A Search pane for the working directory's repo, starting with the query |
| `bb scratch [<text>] [--to <pad> \| --new] [--title <name>]` | Writes the text, or standard input when it is not a terminal (`git diff \| bb scratch`), into a scratch pad (4.15): an empty pad of the active tab when there is one, else a new pad. `--new` always opens a new pad, `--to` appends to an existing one without moving its caret, and `--title` names the pad (3.37) |
| `bb ship` | The Ship pane (4.20) on the working directory's repo, or the Overview outside a repo |
| `bb ship pr <n>` | Shows pull request `n` of the working directory's repo selected in the Ship pane, and prints its number and title (3.37, 4.20) |
| `bb ports` | The Ports pane (4.19) |
| `bb containers` | The Containers pane (4.16) |
| `bb containers logs <container>` | Opens and follows one container's logs in the Containers pane; the container is an id, a name, or keywords (3.37, 4.16) |
| `bb media <play-pause\|next\|previous>` | Sends the command to the app playing media (3.29); `prev`, `play`, and `pause` are accepted too |
| `bb browse [<url>] [--shot [--pane <pane>]]` | A Local Browser pane (4.21) at a loopback address, or on its start page; a bare port, `:port`, `host:port/path`, and a path to an `.html` or `.htm` file (resolved against the shell's working folder) are accepted, and a non-loopback address is refused. Without the Local Browser (macOS, Linux) a loopback address opens in the system browser, and no address or an `.html` file only shows a toast. With `--shot` it waits for the page to load, saves the pane's page as a PNG, and prints the path (3.37, 4.21); Windows only |
| `bb term [<folder>] [-- <command>]` | A terminal of the default profile in the working directory or `<folder>`, typing the command after `--` as one line once its shell is ready |
| `bb term read <pane> [--lines n]` | Prints the last `n` lines (200 by default, 1 to 2000) of a terminal's output, with redraws applied (carriage returns, the cursor moves and line erases a shell prompt repaints with, and wrapping, a wrapped line reading as one) and escape sequences removed; needs the terminal to be open to agents (9.3) |
| `bb term send <pane> <text...> \| - [--no-enter]` | Types text into a terminal and presses Enter, or only types with `--no-enter`; `-` reads the text from standard input; refused into a terminal running a coding agent session (9.3) |
| `bb auth bitbucket [--clear]` | Stores a Bitbucket API token for the Ship pane (3.20), or removes it with `--clear` |
| `bb auth azure-devops <org> [--clear]` | Stores an Azure DevOps personal access token for one organization, or removes it with `--clear` |
| `bb ci [status] [--branch B] [--json]` | The repo's CI as Ship sees it (3.23): repo, branch, short commit, one line per run on the head commit (status, name, duration, link), and the branch's pull request |
| `bb ci wait [--branch B] [--interval SECS] [--timeout DUR] [--json]` | Polls `status` until CI settles, with the exit codes below |
| `bb ci log [--run ID] [--job ID]` | The failure report (3.23) for `--run` or the newest failed run on the branch; with `--job` (which needs `--run`), the whole job log |
| `bb ci rerun [--failed] [--run ID]` | Re-runs a run, or its failed jobs only with `--failed`; needs `ship.cliWrites` |
| `bb ci cancel [--run ID]` | Cancels a run; needs `ship.cliWrites` |
| `bb pr size [--json]` | The branch size meter (3.25): one line with the lines and files this worktree changes against its comparison ref, the `git.branchSizeThreshold` setting, and what the test, lockfile, and generated file exclusions left out; exits 0 at or under the threshold, 1 over it, 2 on any error |
| `bb worktree new <branch> [--from <ref>] [--agent <id>] [--prompt <text>]` | Creates a worktree on a new branch and opens a terminal in it (3.27, 4.27), printing the plan line first |
| `bb db add [--name n] [--tag dev\|test\|prod] [--engine postgres\|sqlserver\|mysql] [--save-password] [--no-wait]` | Reads a connection string from standard input (or, with `--host`, `--port`, `--database`, `--user`, or `--path`, builds the connection from those, and `--password-stdin` reads the password alone) and proposes it in the connection dialog (3.36, 4.33); prints the saved name and id, or exits 1 with "cancelled" |
| `bb db import [path] [--list] [--no-wait]` | Scans the folder's repo (or `path`) for connection strings and offers them in the dialog's candidate list; `--list` prints them (never a password) and opens nothing |
| `bb db list` | Lists the saved connections with agent access: name, id, engine, and tag |
| `bb db query <connection> "<sql>" [--format json\|csv\|md] [--limit n]` | Runs SQL on a connection with agent access, by id, name, or keywords, without its password, and prints the result (3.36) |
| `bb db open <connection> ["<sql>"] [--run]` | Opens a Database pane on any saved connection with the SQL in its editor, running it with `--run` (SQL that reads only); nothing comes back but the connection's name, id, and tag (3.36, 4.33) |
| `bb skill install` | Writes the Claude Code skill that teaches `bb` to `~/.claude/skills/bashboard/SKILL.md` |
| `bb panes [--json]` | Lists every open pane: id, kind, name or title, folder, running command, listening ports, and flags (3.37) |
| `bb help [<command>]` | Lists the commands, or prints one command's usage, details, and examples; `<command> --help` and `-h` do the same |

`src-tauri/cli-commands.json` holds each command's usage, summary, details, and examples. `bb help`
prints the usage and summary lines from it (embedded at build time), `bb help <command>` (or `<command> --help`, ignored after a `--`) prints that command's usage, details, and examples, and the app dialog's CLI tab
(4.18) shows all of it, so the two cannot drift. `bb hook` and `bb statusline`, the entry points
agents' hooks and status lines call (3.3, 3.28), are left out of both, and outside a pane they
exit 0 quietly so an agent never sees them fail.

New panes open as a split of the calling pane, as a favorite does (4.6), in the calling pane's
tab, and focus moves to them. `--collapsed` opens a pane collapsed instead, and `--tab` (`-t`)
opens it as the only pane of a new tab, where `bb open` and `bb git` (with `log` and `show`) skip their reuse of the
tab's Files or Git pane; the core refuses the two together, since a tab holding only a collapsed
pane has nothing to type into. `bb ship` (with `pr`), `bb ports`, and `bb containers` (with `logs`) instead show the
existing pane in any tab or append a tab for it, as their keys do, so the core refuses
`--collapsed` for them and `--tab` changes nothing; `bb media` opens no pane, so the same holds. `--` ends the options, and for `bb term` separates the folder
from the command; for the other commands the words after it are ordinary arguments.

`bb panes`, `bb term read`, `bb term send`, `bb ship pr`, `bb containers logs`, `bb scratch`, and
`bb browse --shot` post to `/pane` (3.37) instead of `/cli`, with the same token and pane headers. They answer
with what they found or did, where `/cli` answers 204, and a pane argument of theirs is an id, a name, or
keywords (3.37). `bb open <path>:<line>`, `bb git log`, and `bb git show` post to `/cli` as the other pane
commands do: the core splits a trailing `:<line>` or `:<start>-<end>` off the path (a bare drive
letter is left alone) and checks it, and the resolved request carries the range, the file, or the
hash to the Files or Git pane.

- **Transport.** `bb` reads `BASHBOARD_HOOK_URL`, `BASHBOARD_HOOK_TOKEN`, and
  `BASHBOARD_PANE_ID`, and posts `{ command, args, cwd, stdin? }` to `/cli` on the hook receiver
  (3.3) with the same token and pane headers. `cwd` is the process's working directory as a
  native path (a Windows path on Windows); relative paths in `args` are resolved against it in the core.
- **Answers (`/cli`).** 204 on success, 403 for a bad token, 404 for an unknown pane, 413 for a body over
  1 MiB, and 400 with a JSON `{ error }` for an unknown command, bad arguments, or a path that
  does not exist. `bb` prints the error to stderr and exits 1; on success it prints nothing and
  exits 0. Success means the core accepted the command, not that the front end carried it out:
  a pane whose pty is alive but which is mid-close drops the command with a console warning.
- **Outside the app** (no `BASHBOARD_HOOK_URL`), `bb` prints that it only works inside a
  Bashboard pane and exits 1 (2 for `bb ci wait` and `bb pr size`), except `bb auth` and `bb skill install`.
  When the app that opened the pane has exited (`BASHBOARD_HOOK_OWNER`, 3.3), `bb` prints that
  that Bashboard is no longer running and exits 1 before sending anything.
- **`bb ci`** posts to `/ci` (3.23) instead of `/cli`, with the same token and pane headers and
  the working directory as `cwd`, and waits up to 60 s for each answer, since a code host can be
  slow. It reads the answer by status: on 200 it prints the result (`--json` prints the body as
  indented JSON), and on any other status it prints the body's `error` to stderr, or "Bashboard
  answered <status>" for an empty body, and exits 1, whether that is a refused write (the message
  names `ship.cliWrites`), a run that does not exist ("No failed run on <branch>." from `log`
  with no failed run), or a failure from the host. Arguments are checked before any request:
  `--branch` and `--json` go with every subcommand, `--flag=value` works, `--interval` and
  `--timeout` belong to `wait`, `--run` to `log`, `rerun`, and `cancel`, `--job` to `log` (with
  `--run`), and `--failed` to `rerun`; anything else is an error that exits 1. The branch is the
  checked-out one unless `--branch` says otherwise. `rerun` and `cancel` are refused unless
  `ship.cliWrites` is on, and print the run id they acted on. `status` prints the repo, branch,
  and short head commit, one line per run, and the pull request line, and does not list run or
  job ids (`--json` carries each run's `id`); `log` prints the failure report, or with `--job`
  the job's full log, and notes on stderr when the host's log was cut to its last 1 MiB.
- **`bb pr size`** posts `{ cwd }` to `/size` (3.25), with the same token and pane headers, and
  waits up to 30 s for the answer, since a diff can take a moment on a large repo. It prints one
  line, "512 lines in 14 files against origin/main (threshold 400; tests, lockfiles, and
  generated files excluded: 210 lines in 6 files)", with "threshold off" when `git.branchSizeThreshold` is 0, or, with no
  comparison ref, "No comparison ref, so the branch size is not measured (threshold 400)."
  `--json` prints the whole answer, `{ size, threshold }`, as indented JSON; it is the only
  option, and anything else is an error. Exit 0 means the count is at or under the threshold, the
  threshold is 0, or there is no comparison ref; exit 1 means strictly over it. Every error exits
  2, not 1: bad arguments, running outside a pane, a folder outside a git repo, Bashboard
  unreachable, or a bad token, because 1 is reserved for "over", and 2 means "unknown", not "too
  big".
- **`bb worktree new`** posts to `/worktree` (3.27) twice with the same token and pane headers:
  first with `dryRun` (waiting up to 30 s), printing the plan line, then for real (waiting up to 5
  minutes, since it fetches and copies files), printing what it created. Any error exits 1.
- **`bb db`** posts to `/db` (3.36) with the same token and pane headers and the working directory
  as `cwd`. Standard input carries every secret: for `add` the connection string, or with the field
  flags and `--password-stdin` the password alone (only its line ending is removed); a terminal is
  refused rather than prompted for, and an empty input is an error. Neither is ever an argument: a
  positional word, an option that names a password (`--password`, `--pwd`), and one that names a
  connection string (`--url`, `--connection-string`) are refused with a message that says to pipe
  it, and no message repeats a value the user typed. `bb` prints the core's answer by its shape:
  `Saved <name> (<id>)`; a line saying the dialog is open, for `--no-wait`; for `import --list`
  one line per candidate (`name  engine  host=...  database=...  source=...  tag=...`, with
  `(password found)` when the file held one) or "No candidates found"; for `list` a table of name,
  id, engine, and tag, or "No connections". `query` prints the result text as the core formatted it
  (`--format` is `md` by default) and, when a result stopped at the row limit, a note on standard
  error; when the database returned an error (`failed` in the answer) it prints the output, which
  holds the error, and exits 1. A cancel, or the core's idle cancel, ends `add` and `import` with
  `bb: cancelled` on standard error and exit 1, and every other failure, including the
  core's 400s (a refused script, agent access off, an unknown connection), prints `bb: <error>` and
  exits 1. `add` and `import` wait up to 12 minutes, longer than the core's idle cancel of a
  proposal (3.36), so the core's verdict arrives first; `list` and a command with `--no-wait` or
  `--list` wait 5 s, and `query` up to 30 minutes. `--` ends the options of `query`, so SQL that
  starts with a dash works, and `--limit` takes a positive number.
- **`bb ci wait`** is a client loop over `status`, one request per `--interval` (default 30 s;
  a value below 10 s is raised to 10 s, not rejected), and prints one line each time the head
  commit, a run's status, or the pull request changes (with `--json`, the answer itself, and the
  closing line goes to stderr). `--timeout` takes seconds, or `s`, `m`, and `h` amounts such as
  `90s`, `30m`, `1h`, or `1h30m`, defaults to 30m, and must be more than zero. It stops when:
  every run on the head commit is final and none failed or was canceled, or the pull request
  merged (exit 0); a final run failed or was canceled (exit 1); or it gives up (exit 2): the
  `--timeout` passed, no run appeared on the head commit within 5 minutes (the clock restarts
  when the head commit changes, as after a push), 8 reads in a row failed, or the pull request
  was closed without merging. A read fails, and counts toward the 8, only when Bashboard is
  unreachable, sends an unreadable reply, or answers with a 5xx; a 400, 403, or 404 (not in a repo, a bad token, no live
  pane) ends the wait at once with exit 2, as do bad arguments and running outside a pane,
  because exit 1 is reserved for failed CI. Run statuses `queued`, `running`, and `waiting` are
  not final, so a run that waits for a person (such as an approval) keeps `wait` waiting; every
  other status is final, and only `failure` and `cancelled` count as failed (`other` does not).
  A merged pull request ends the wait with exit 0 whatever its runs say. Exit 2 means "unknown",
  not "failed". The decision is a pure function of the previous state, the new status or error,
  and the elapsed time, so each rule is unit tested.
- **`bb skill install`** writes the skill compiled into `bb` and the app
  (`src-tauri/skills/bashboard/SKILL.md`, installed by `skill_install.rs`, which `bb` includes by
  path and the Help tab's Setup list (4.18) also calls)
  to `~/.claude/skills/bashboard/SKILL.md` under the user's home folder (`HOME`, else
  `USERPROFILE`), creating the folders. It overwrites only a file whose front matter carries
  `bashboard-skill: true`, so a file the user wrote by that name is left alone and the command
  refuses with exit 1; a file identical to the skill is left alone and reported as already up
  to date. Like `bb auth`, it talks only to the file system. The skill tells an agent when to run
  `bb ci wait` after a push, how to read its exit codes, to run `bb ci log` after a failure, that
  re-run and cancel need the user's setting and are not to be worked around, to run `bb pr size`
  before committing and, on exit 1, to tell the user the count and propose how to split the work
  before going on, and what the pane commands do.
- **`bb auth`** talks only to the OS credential store, never to the app, so it works in
  any terminal. `bb auth bitbucket` stores a Bitbucket API token, and `bb auth azure-devops <org>`
  an Azure DevOps personal access token (PAT) for that one organization, so each organization
  needs its own. Each reads the token from a hidden prompt (console echo off), or from standard
  input when that is not a terminal (up to 1 MiB, first line used). A token that is empty or over
  2,560 bytes is refused, as is an organization that is empty, holds a slash, whitespace, or a
  control character, or is written as a flag. `--clear` follows the provider (and the
  organization) and deletes the credential, saying when none was stored. Where and under which
  names the token is stored is the credential store's (3.35), which `bb`, the Accounts tab
  (4.20), and the Ship pane's token sources (3.20) share, so they agree on targets, size limit,
  and cleanup. On Linux, `bb` cannot read the app's settings, so it writes the fallback
  credentials file only when that file already exists, which means the user allowed it in the
  Accounts tab, and otherwise fails with a message saying to start a keyring or save a token once
  from the Accounts tab.
- The core emits `cli://command` with the pane id and the resolved request; the front end's
  `Workspace` carries it out exactly as the matching dashboard or keyboard action would, so `bb`
  can do nothing the UI cannot. The `/db` route emits the same event for `bb db open`, with a
  `database` action (3.36), since only it reads the saved connections. The `/pane` route emits it
  with a `replyId` for the commands whose result lives on the page, and waits for the answer (3.37).

## 3.14 Shell integration install (`src-tauri/src/shell_integration.rs`)

Working-directory reporting and the command-start and command-end markers (OSC 133) come from a
few lines in Git Bash's `~/.bashrc`. A folder on a drive (`/c/...`) goes out as OSC 7, built from
`$PWD` with no subprocess; only Git Bash's own folders such as `/tmp` run `cygpath -w` and go out as
OSC 9;9, since starting a process in Git Bash costs a noticeable fraction of a second per prompt. The setup wizard (4.17) installs them with
`shell_integration_preview(shell)` and `shell_integration_install(shell)`, where `shell` is the
profile id `gitBash` or the id of a profile that runs zsh, fish, or, off Windows, bash; cmd and PowerShell need no lines, since
the core starts them with a prompt that reports the folder (3.1). The lines are the snippets in
setup.md's "New panes in the current folder" and its zsh, macOS/Linux bash, and fish sections; a test
requires each to match byte for byte, ignoring line endings.

zsh, the macOS default, takes the same reports from a `preexec` hook (OSC 133 C) and a `precmd`
hook placed first in `precmd_functions` (OSC 133 D, the folder as OSC 7, the AWS context). A
profile takes lines when it is Git Bash or its executable is named `zsh`, `bash`, or `fish`, which the
core marks with `integration` on each profile (3.1), so on macOS it is usually `loginShell`. The
core checks a non-Git Bash id against its own Unix profile list before writing anything. Bash
off Windows gets its own lines in `~/.bashrc`: every
folder goes out as OSC 7 with no `cygpath`, and the OSC 133 markers are sent only from bash 4.4,
which added `PS0`. macOS's bash 3.2 would send the end marker without the start one, and a pane
that has seen a marker trusts markers over its process check, so it would read as idle mid-command. zsh's file is
`.zshrc` in `ZDOTDIR` when set, else in `HOME`, backed up the same way; it has no
`.bash_profile` counterpart. Off Windows, the front end takes an OSC 7 path as the POSIX path
it names (`src/osc.ts`), subject to the host and network-root checks in workspace.md section 4.2.

fish reads every `.fish` file in `conf.d` under its config folder (`$XDG_CONFIG_HOME/fish`, else
`~/.config/fish`), so its lines are a whole file, `conf.d/bashboard.fish`, with no marked block.
Functions on the `fish_preexec` and `fish_postexec` events send OSC 133 C and D, and one on
`fish_prompt` sends the folder as OSC 7 and the AWS context. fish 4.0 and later emit their own
OSC 133 markers (A, B, C, and D, but no OSC 7), so the file sends C and D only when
`$FISH_VERSION` is 3.x; doubled, every command would start and finish twice. The file is
`installed` when it equals the snippet, `outdated` when it starts with the snippet's Bashboard
comment line but differs, and `custom` (left alone) otherwise; an outdated file is backed up
before it is rewritten.

The install writes the snippet between two marker lines at the end of the file:
`# >>> bashboard shell integration >>>` and `# <<< bashboard shell integration <<<`. The file is
`~/.bashrc`, with home as `HOME`, then `USERPROFILE`, as Git Bash resolves it.
`shell_integration_preview` returns the shell, the file's path, the status, the block to add,
whether the file or `.bash_profile` would be created, and a warning.

| Status | Meaning | Install does |
| --- | --- | --- |
| `missing` | No file, or no Bashboard lines in it | Appends the block, after a blank line |
| `installed` | A marked block equal to the current snippet | Nothing |
| `outdated` | A marked block that differs from the current snippet | Replaces the block in place |
| `handAdded` | The snippet, or an earlier published one, appears verbatim without markers | Replaces those lines with the marked block, in place |
| `custom` | A begin marker with no end marker, or lines of the user's own (a `__bashboard_prompt` function) that are not the snippet | Refuses; the user updates the lines by hand |

- **Backup.** An existing file is copied to `<file>.bashboard-backup` beside it before it is
  rewritten. The write is atomic (the helper the hook install uses, 3.3).
- **Encoding and line endings.** The file's own line endings are kept, and lines outside the
  block are rewritten byte for byte. `.bashrc` must be UTF-8; anything else is left alone with an
  error.
- **Login shells.** Git Bash's login shell reads `~/.bash_profile`, not `~/.bashrc`. When that
  file is missing, the install creates it with the two standard lines that source `~/.profile`
  and `~/.bashrc`. When it exists and never mentions `.bashrc`, the preview carries a warning
  and the file is left untouched. Bash off Windows goes by the file a login bash actually reads,
  the first of `~/.bash_profile`, `~/.bash_login`, and `~/.profile` that exists: one that
  mentions `.bashrc` (Ubuntu's `~/.profile`, Fedora's and Arch's `~/.bash_profile`) needs nothing,
  one that does not gets the warning, and with none of the three `~/.bash_profile` is created.
  A `~/.bash_profile` created beside Ubuntu's `~/.profile` would source `~/.bashrc` twice. The
  Unix bash lines also add themselves to `PS0` and `PROMPT_COMMAND` only once, so a `~/.bashrc`
  read twice still marks each command once.
- Panes already open do not pick the lines up until their shell reads the file again
  (`source ~/.bashrc`).

## 3.15 Git install (`src-tauri/src/git_install.rs`)

`git_install_status` reports `gitFound`, `installer` (`winget`, `xcodeSelect`, or null), and
`installCommand` (a string on Linux for a recognized distribution, else null), and the setup
wizard's Git step (4.17) shows while `gitFound` is false.

**Windows.** Git Bash is the default shell, so `gitFound` means Git Bash was found (3.1), and
the step installs Git for Windows with winget. `installer` is `winget` when `winget.exe` is
found: on `PATH`, then at the App Execution Alias under
`%LOCALAPPDATA%\Microsoft\WindowsApps`, which a GUI process may not have on its `PATH`.

`git_install` runs `winget install --id Git.Git -e --source winget --silent
--accept-package-agreements --accept-source-agreements --scope user` with no console window.
`--scope user` runs the installer for the current user, so there is no admin prompt and Git
lands in `%LOCALAPPDATA%\Programs\Git`, a location the profile detection already checks
(3.1). The command times out after 15 minutes. On failure the error carries the last lines of
winget's output, with its progress spinner collapsed. When the install succeeds, the front end
reloads the shell profiles so the new Git Bash is offered without a restart.

When winget is missing, the step offers a link to git-scm.com instead (opened through
`open_url`) and asks the user to run setup again once Git is installed.

**macOS.** `/usr/bin/git` is always present, but until Apple's Command Line Tools are installed
it is a stub that opens their installer instead of running. So `gitFound` is
`xcode-select -p` succeeding, or a Homebrew git in `/opt/homebrew/bin` or `/usr/local/bin`, and
`installer` is always `xcodeSelect`. `git_install` runs `xcode-select --install`, which opens
macOS's own installer and returns; the install runs there, outside the app, so the step reads
"Installer opened; Git is ready once it finishes" rather than waiting for it.

**Linux.** `gitFound` is `git` on `PATH`, and there is no installer: `git_install` always
fails and the app never runs a package manager, which needs root and differs by distribution.
Instead `installCommand` is the command the user runs themselves. The core reads
`/etc/os-release`, else `/usr/lib/os-release`, and matches its `ID` and then each word of
`ID_LIKE` (first match wins, values may be quoted) against a table, so a derivative with no
entry of its own gets its parent's command:

| `ID` or `ID_LIKE` word | Command |
| --- | --- |
| `debian`, `ubuntu`, `kali`, `linuxmint`, `pop` | `sudo apt install git` |
| `fedora`, `rhel`, `centos`, `almalinux`, `rocky` | `sudo dnf install git` |
| `arch`, `cachyos`, `manjaro`, `endeavouros` | `sudo pacman -S git` |
| `gentoo` | `sudo emerge --ask dev-vcs/git` |
| `opensuse`, `suse`, `opensuse-leap`, `opensuse-tumbleweed`, `sles` | `sudo zypper install git` |

An unrecognized distribution, or no readable file, gives null, and the step links to git-scm.com
instead.

## 3.16 Updates and releases

Installed apps update themselves through Tauri's updater plugin. `plugins.updater` in
`tauri.conf.json` holds the public signing key and one endpoint,
`https://github.com/BradleyKH/bashboard/releases/latest/download/latest.json`, which resolves to
the newest non-prerelease release. The Windows install mode is `passive`: the NSIS installer
shows its progress without prompts.

`latest.json` holds one entry per package: the NSIS installer and the Linux `.deb`, `.rpm`,
AppImage, and Arch package (`linux-x86_64-deb`, `-rpm`, `-appimage`, `-arch`). The plugin looks
up `<os>-<arch>-<package type>` and then `<os>-<arch>`, reading the package type the bundler
patched into the binary (3.13). On a `.deb` or `.rpm` install it downloads the package and runs
`dpkg -i` or `rpm -U` through `pkexec`, then a zenity or kdialog password prompt, then a terminal
`sudo`. On an AppImage it writes the new AppImage over the running one's file (`$APPIMAGE`),
keeping its mode, so the file's folder has to be writable; the menu entry 3.32 wrote still
points at it. There is deliberately no bare `linux-x86_64` entry, which every type would fall
back to. A macOS build finds no entry.

The Arch package carries the `.rpm`'s binary, so the plugin alone would run `rpm -U` on Arch.
`pacman_update.rs` handles it instead: `update_target` asks `pacman -Qqo` whether pacman owns the
running binary (once, before an update can replace it, and never inside an AppImage), and if so
returns `linux-x86_64-arch`, which `updater.ts` passes to `check()`. Installing then goes through
`update_install_pacman`, which checks that target from Rust, downloads with the plugin (verifying
the signature), sends the plugin's own download events over a channel so the banner reads the
same, writes the package into a new `0700` folder with a random name (under `$XDG_RUNTIME_DIR`
when that is the user's own private folder, else the temp folder), checking that the folder is
the user's and owner-only so no other account can swap the package before root reads it, and
runs `pkexec pacman -U --noconfirm`. Its
errors use the plugin's wording (pkexec's 126 and 127 become "Authentication failed or was
cancelled", any other failure "Failed to install package" with pacman's last line).

`src/updater.ts` exports `checkForUpdate({ manual, confirm })`. It runs once at launch after the
workspace is up, quietly, and again from the app dialog's About tab (4.18) or the
command palette's Check for updates entry (4.5), both of which also report "up to date" and
failures. It does not check in a dev build, which has no installed bundle to replace; a manual
check there says so in a toast. An available update shows as a banner (`updateNotice.ts`) with
Install and restart and Later. Installing first asks for confirmation through the shared confirm dialog,
because restarting ends every running shell and any command or Claude session in it; the
confirmation notes that the layout reopens on the next launch when `restore.enabled` is on. The
update then downloads with progress shown in the banner (on Linux, "Installing update..." while
the password prompt and the package manager run), installs, and relaunches the app.

**Failures.** `updateErrorModel.ts` turns the plugin's error text into a sentence, and says
whether to offer a Download button that opens the latest release page. A manual check that fails
shows it in a toast; one with no entry for the install (a macOS build, or a Linux binary no
bundler stamped) says the install cannot update itself and offers Download. A failed install leaves the running app as it was and
turns the banner red with Later, Download when offered, and Try again. On Linux, a canceled
password prompt usually surfaces as the package error (the terminal `sudo` fallback fails with
no terminal), so both say the update was not installed and suggest trying again or installing
the downloaded package with the package manager. If the install succeeds but the relaunch fails, the banner says
the new version is installed and to reopen Bashboard.

**Signing and releases.** Every update package is signed with a minisign key pair whose public
key is committed in `tauri.conf.json`, so an installed app installs only packages the maintainer
built; losing the private key would strand installed apps, so it is backed up. On Windows,
`bashboard.exe`, `bb.exe`, and the installer are also Authenticode signed through Azure Artifact
Signing when the release workflow has its credentials, so SmartScreen warns less. Pushing a
`v<version>` tag runs `.github/workflows/release.yml`, which publishes the NSIS installer, the
`.deb`, `.rpm`, Arch package, and AppImage, a `.sig` for each, and `latest.json`, only after every
check passes, so a broken build never becomes the release the updater reads. The steps, secrets,
and release notes are in [development.md](../development.md#releasing).

**Installer.** The NSIS installer installs per user, shows the license page, carries the
Bashboard header and sidebar images (`src-tauri/installer/`), sets the publisher, and offers a
desktop shortcut on its finish page. The product name is Bashboard and the executable stays
`bashboard.exe`.

**Terminal font.** The JetBrainsMono Nerd Font Mono regular and bold weights ship inside the app
as WOFF2 files (`src/assets/fonts/`, declared in `src/fonts.css`, licensed under the SIL Open
Font License, whose text sits beside them). `fontsReady()` in `src/fontsReady.ts` resolves once
both weights have loaded, or after 2 seconds, and `main.ts` awaits it before building the
workspace, since xterm.js measures its character cell when a terminal opens.

## 3.18 Single instance (`src-tauri/src/second_instance.rs`)

Release builds register `tauri-plugin-single-instance` before every other plugin. A second
launch finds the running app through the plugin (on Windows, a named mutex keyed on the app
identifier), hands it its
arguments and working directory, and exits. The running app unminimizes, shows, and focuses the
main window, then emits `instance://launched` with the folder for a new tab, or `null`. The
folder is the first argument that names an existing folder; without one, it is the working
directory, unless that is empty, missing, the exe's own folder (where Start menu and taskbar
shortcuts start), or the Windows folder or below. On a folder, the front end opens a new tab
there (4.10). Debug builds skip the plugin, since they share the identifier and a dev run starts
beside the installed app; their saved state is already separate (3.6).

A first launch keeps its own folder argument (working directory alone does not count) for the
front end, which takes it once through `startup_folder_take` after restoring the workspace: it
opens a new tab there, or starts the first pane there when nothing was restored. Taking clears
it, so a page reload does not repeat the tab.

The installer adds "Open in Bashboard" to Explorer's context menu through `installer/hooks.nsh`:
per-user verbs under `HKCU\Software\Classes` for `Directory\Background`, `Directory`, and
`Drive`, each running `bashboard.exe "%V"`, removed on uninstall. Explorer quotes a drive root as
`"C:\"`, which reaches the app as `C:"`; the folder check repairs that to `C:\`. On Windows 11
these verbs sit in the classic menu ("Show more options"), since the top-level menu takes only
shell extensions registered by a signed package.

Linux has no shared context menu, so the `.deb`, `.rpm`, and Arch package add the same action
per file manager: a KDE service menu (`/usr/share/kio/servicemenus/bashboard.desktop`, from
`src-tauri/linux/kio-servicemenu.desktop`) puts "Open in Bashboard" in Dolphin's menu on a
folder, and a Nemo action (`/usr/share/nemo/actions/bashboard.nemo_action`) does it in Cinnamon's
Nemo; both run `bashboard %F`. Such a launch carries no startup token (Dolphin sets neither
`DESKTOP_STARTUP_ID` nor `XDG_ACTIVATION_TOKEN`, on X11 or on Plasma 5.27 or 6 Wayland), so the running instance's own raise would be
refused by focus-stealing prevention and the new tab would open behind the file manager.
`src-tauri/src/window_raise.rs` works around it on X11 (a `_NET_ACTIVE_WINDOW` request posing as
a pager) and on KWin's Wayland (a one-shot KWin script); elsewhere, as under Mutter, the new tab
still opens behind the file manager.

The application's own desktop file declares no `MimeType`: listing `inode/directory` there would make Bashboard a candidate default for opening folders, and where no
default is set (KDE sets none for GIO) GIO apps such as a browser's Show in folder would open
Bashboard instead of the file manager. Nautilus (GNOME), Thunar (Xfce), and Caja (MATE) take no
action file a package can ship, so there Bashboard opens a folder only from a shell or from the
file manager's Open With Other Application.

## 3.22 Crash recovery and log (`src-tauri/src/crash_recovery.rs`, `src-tauri/src/app_log.rs`)

**Panics.** Release builds unwind rather than abort, so a panic ends only the thread it happens
on, and the ptys, which would die with the process, keep running. The panic hook writes one
stamped line naming the thread. Shared state is locked through `lock_or_recover`
(`src-tauri/src/lock.rs`), which takes back a lock a panicking thread poisoned instead of
spreading the panic to every later caller. Two long-lived loops also contain panics per item:
the hook receiver answers each request inside `catch_unwind`, and a pty's reader drops a sink
that panics while it keeps filling the output tail, so a reattached page still gets output.

The core and its ptys outlive the page, so a WebView failure must not leave a live process
behind a dead window. On Windows the main window's `ProcessFailed` event drives recovery:

- **Browser process exited.** The whole WebView is gone and cannot be reloaded. The core marks a
  rebuild, destroys the window, holds off the exit that destroying the only window requests, and
  once the runtime has released the `main` label builds the window again from its config entry,
  with the same per-window setup as at startup. The new page starts as a reload does: it
  restores the saved workspace, reattaching each terminal to its still-running shell (3.1, 4.9).
  If the window cannot be rebuilt, the app exits rather than run with no window.
- **Page renderer exited.** The WebView reloads the page.
- **Page renderer unresponsive**, and every other kind (GPU, utility, a Local Browser frame's
  renderer): logged only. An unresponsive page can recover on its own; the watchdog below and
  the close fallback are the ways out when it does not.

On macOS, WKWebView has no browser process to lose; its one failure event is the page's web
content process ending, from a crash or because macOS reclaimed it under memory pressure. Tauri
takes that handler on the app builder (`on_web_content_process_terminate`), and for the main
window it reloads the page as for WebView2's page renderer, falling back to a rebuild if the
reload fails. On Linux, WebKitGTK's web process can end the same way, from a crash, the kernel's
OOM killer, or WebKit's memory limit, and Tauri forwards nothing for it, so `crash_recovery::watch`
connects the WebView's `web-process-terminated` signal (through the `webkit2gtk` crate) and
reloads the page, which starts a new web process.

Either recovery also clears the Local Browser registry (4.21), whose bindings name CDP sessions
of the old page.

**Hung-page watchdog** (`src-tauri/src/page_watchdog.rs`). Every 5 seconds the core emits
`watchdog://ping`, and the page answers with `page_pong` (`src/pageWatchdog.ts`, registered first
thing at startup). Events run promptly in a hidden page, unlike its throttled timers, so the
check holds while the window is covered; time spent minimized does not count, and neither does
time the machine spent asleep: a watchdog tick arriving more than 20 seconds after the last one
means nothing could run, so the count restarts from that tick. Until the first
answer after a load, nothing is judged. After 30 seconds without an answer, a native dialog
offers Reload or Wait. Wait allows another 30 seconds; Reload reloads the page, unless it has
answered meanwhile, and a page still silent 30 seconds after that is rebuilt as for a dead
browser process. Either crash recovery path above disarms the watchdog until the new page
answers. Debug builds skip it, since a page paused at a breakpoint looks hung;
`BASHBOARD_WATCHDOG=1` turns it on.

The close button waits on the front end's close handler, which saves before destroying the
window. Each `CloseRequested` arms a fallback: if the same window is still open 8 seconds later,
the core destroys it, so a hung or dead page cannot hold the window open. A window rebuilt in
the meantime is not affected.

A release build has no console, so `app_log` points the process's stderr handle at
`bashboard.log` in the app's log folder (`%LOCALAPPDATA%\dev.bashboard\logs` on Windows) at
startup, and every `eprintln!` in the core lands there. A file over 1 MB is set aside as
`bashboard.old.log` first. Startup, each failed WebView2 process, each rebuild, and each forced
close write a line with a UTC timestamp, as do each panic and each watchdog action. The page
sends its uncaught errors, unhandled rejections, and failed pane restores through
`frontend_error(text)` (`src/errorReport.ts`), which logs them as `page:` lines; the page drops
an immediate repeat and anything past 20 a minute, and the core caps each at 4000 characters.
Debug builds keep stderr on the terminal.

## 3.31 WebKitGTK environment (`src-tauri/src/webkit_env.rs`)

On Linux, WebKitGTK's DMA-BUF renderer draws a blank window on NVIDIA's proprietary driver and
on some others; `WEBKIT_DISABLE_DMABUF_RENDERER=1` falls back to a renderer that works there.
WebKit reads the variable when it starts its web process, so `webkit_env::apply` sets it at the
top of `run`, before Tauri starts any thread (setting a variable later would race other
threads' reads of the environment). Settings are not loaded yet at that point, so it reads
`linux.disableDmabufRenderer` (`auto`, `on`, or `off`) straight from the settings file, at the
path Tauri's config folder gives it on Linux (`$XDG_CONFIG_HOME` or `~/.config`, then
`dev.bashboard`). `auto` turns the renderer off when `/proc/driver/nvidia/version` exists. A
value the user already set in the environment wins and is left alone. When the app set the
variable itself, `child_process::prepare` removes it from every program the app starts, so a
browser or another WebKit app opened from a pane keeps its own renderer.

## 3.32 AppImage menu entry (`src-tauri/src/appimage_entry.rs`, `src/appImageOffer.ts`)

An AppImage is one file that nothing registers, so it has no applications-menu entry, no icon,
and no Open with Bashboard for folders. When the app runs from one (`APPIMAGE` names its file, on
Linux only) and `$XDG_DATA_HOME/applications/bashboard.desktop` (default
`~/.local/share/applications`) does not exist, `appimage_entry_status` says to offer, and the
front end shows one toast, after the first run's setup and tour card, asking to add Bashboard to
the applications menu. Its **Add** button calls `appimage_entry_install`; leaving the toast alone
is the decline. The offer is shown once, whatever the answer: `appImageOfferShown` (8) is set when
it appears, so a launch after a decline or a missed toast stays quiet. Deleting the entry by hand
does not bring the offer back.

The install writes the desktop file with the keys of the package's template, except that `Exec`
and `TryExec` name the AppImage: `Exec="<path>" %F` (quoted per the Desktop Entry Specification
when the path has spaces or other reserved characters, with `%` doubled), `Icon=bashboard`,
no `MimeType` (3.18 says why), the same `Categories` and `Keywords`, and `StartupWMClass=bashboard`.
Every Linux entry, the packages' included, is named `bashboard.desktop` to match the app id
(`bashboard`), which a Wayland compositor uses to find a window's icon. The packager names the
file after the product name, so `tauri.linux.conf.json` sets `productName` to `bashboard`, and the
template spells `Name=Bashboard` itself.
Beside it go the two file manager actions of 3.18, each running the AppImage: the KDE service
menu at `$XDG_DATA_HOME/kio/servicemenus/bashboard.desktop`, made executable since KDE runs a
service menu from the user's folder only then, and the Nemo action at
`$XDG_DATA_HOME/nemo/actions/bashboard.nemo_action`, whose `Exec` is quoted for a shell, the way
Nemo splits it. It copies `bashboard.png` from each
`usr/share/icons/hicolor/<W>x<H>/apps/` folder of the AppImage's mount (`APPDIR`) to the same
place under `$XDG_DATA_HOME/icons`, skipping a folder whose name is not a plain size. A mount with
none falls back to the top-level `bashboard.png`, then `.DirIcon`, filed under the size its PNG
header declares. Icons and actions are written before the desktop file, so a failure never leaves
an entry without them, and each file is replaced atomically. Last, `update-desktop-database`
runs on the applications folder when it exists; its failure is ignored. The entry points at the
AppImage's current path, so moving the file leaves the entry stale until it is edited.

## 4.17 Setup wizard

Shown at launch when `settings.json` did not exist before that launch (the settings payload's
`firstRun`), and from the Run setup button in the app dialog's Help tab (4.18). Each step saves through
`settings_set` as soon as a choice is made, so leaving partway keeps what was chosen. Every step
has Back, Next, and Skip setup.

1. **Git.** Shown only while Git (Git Bash on Windows) is missing (3.15). With winget available,
   an Install Git button runs the install and shows its progress and result; the step stays in
   the list once Git is installed, reading "Git installed". On macOS, Install Command Line Tools
   opens Apple's installer. On Linux the step shows the distribution's install command with
   Copy and Check again buttons and never runs it; Check again reads the status once the user
   has run the command in a shell. With no known command, a button opens git-scm.com, as it
   does on Windows without winget. The Help tab's setup status row (4.18) offers Copy command
   on Linux.
2. **Shell.** The available profiles (3.1); sets `shell.defaultProfile`.
3. **Shell integration.** For the shell new panes open with: the chosen default when it is
   installed, else the first installed profile, as the core resolves it (3.1). Shown when that
   shell takes lines (Git Bash, zsh, bash off Windows, or fish) and its startup file does not already hold the current block (3.14);
   hidden for the other shells, which need no lines, and when the file's state could not be read. The
   file's state is read in the background when the wizard opens, so changing the Shell step's
   choice adds or drops this step at once, updating the step count without re-rendering the
   Shell step. It lists the lines and the file they go in, notes the backup, any `.bash_profile`
   it will create, and any warning (a `.bash_profile` that skips `.bashrc`), and runs the install
   with Add to .bashrc. A `custom` status shows the lines and an error instead of the
   button.
4. **Editor.** The editors found (3.12) and the file's default app; sets `editor.preferred`.
5. **Favorites.** A folder field, starting at the first of `~/source/repos`, `~/src`, `~/code`,
   and `~/projects` under the home folder that exists (`first_repo_dir` in `src-tauri/src/setup.rs`), with an example path for the OS as its
   placeholder (`repoFolderPlaceholder`), listing its subfolders that are git repos with
   checkboxes. The subfolders come from
   `setup_repo_candidates(dir?)` (`src-tauri/src/setup.rs`), which lists the direct subfolders
   holding `.git`, as a folder or as a worktree's file. On macOS a scan of the home folder
   passes over Desktop, Documents, Downloads, Library, Movies, Music, and Pictures, since
   looking inside each raises a privacy prompt and a denial holds for every pane's shell. Add appends the checked ones to
   favorites, skipping any already there. When some listed repo's remote is on a code host Ship
   reads (`forge_repo`, 3.20), an unchecked-by-default box under the list, "Also pin them to the
   Ship Overview, for pull request and pipeline alerts", makes Add (reading **Add and pin**) also
   pin the checked ones that are, in one write to `ship.pinnedRepos` with each clone as the
   pin's `root` (4.20), skipping repos already pinned. Pins cost polling and, on Bitbucket, the
   request budget, so pinning is a choice rather than a side effect of favoriting.
6. **Agents.** Shown while a detected agent (3.2) lacks the hooks, or while Claude Code has run
   here and the Claude Code skill (3.13) is missing or out of date; lists each detected agent
   with its hook state (Codex and Copilot marked as a preview), explains the hooks, and runs each
   agent's install with its confirmation (3.3). An installed Codex hook that is not yet trusted
   says Codex will ask to trust it on its next start. Below the hooks, the skill is offered as
   an opt-in (`skillOffer` in `setupModel.ts`): a note on what it teaches and the path it writes,
   and Install skill (Update skill for an older copy), which writes it at once through the same
   code as `bb skill install`. A current skill, or the user's own file by that name, is not
   offered.
7. **Look.** Applied live, in the Settings tab's terms (6.2). Background (None, Swirling
   Lights, Galaxy, Matrix, Wave, Image, Slideshow; `backdrop.style`). Image and Slideshow open the native picker
   (`backdrop_image_pick`, 6.5) for a file or folder and save the style only once it returns a
   path (`backdrop.image.file` or `backdrop.image.folder`), so canceling changes nothing; a line
   under the row then names the picked path with a Change button, and Fit and the slideshow's
   timing stay at their defaults for the Settings tab. Animate the background
   (`backdrop.animate`), shown only for Swirling Lights, Galaxy, Matrix, and Wave, and Brightness (Low, Medium,
   High, the scrim presets of section 5 from darkest), hidden under None. Accent
   color as swatches of its presets (`accentColor`), and Text color as an Accent tint swatch, drawn
   from the accent shown, and a White one (`contentTextColor`). Picking Matrix turns the accent
   to the Green preset while it is still at its default, to go with the green rain, and the
   accent tint follows; picking another background turns the accent back only when the wizard
   turned it green and it is still green, so a color the user chose is never overridden.

## 4.18 App dialog

One modal (`appDialog.ts`) holds the tabs Help, Settings, Accounts, Shortcuts, CLI, and About, in that order
(`appDialogModel.ts`). Each entry point opens its own tab: the dashboard's ? button and F1
(`showHelp`) open Help, ⚙ and Ctrl+, (`openSettings`) open Settings, and `showAccounts`,
`showShortcuts`, `showCli`, and `showAbout` (no default keys; all six are in the command palette,
the first as "Manage code host accounts") open the rest.
Opening it while it is open switches tabs. The dialog has one fixed size, so switching tabs never
moves its edges, and each tab scrolls inside it.

A tab builds on its first visit and stays built, with its filter and scroll, until the dialog
closes, when every built tab is torn down (Settings commits a pending edit then). Leaving
Shortcuts ends any recording or open strip. The backdrop dims the window behind the dialog except
on Settings, where it stays clear so color and brightness changes preview at their true values;
a click on it closes the dialog either way.

Keys: Escape closes. Ctrl+Tab and Ctrl+PageDown move one tab right, Ctrl+Shift+Tab and Ctrl+PageUp
left, wrapping, and Left and Right do the same while a tab button has focus. A chord or function
key bound to one of the six actions above switches to its tab, or closes the dialog when that tab
already shows, so F1 toggles Help. Plain keys never switch, since they may be typing into a field.
Up and Down scroll the open tab by a line and Page Up and Page Down by a page, whatever has focus,
except in a control that steps a value or moves through lines with them (a text area, select,
number or range input, or list); a one-line text field scrolls the tab too.
The Shortcuts tab's recorder sees keys first while it records (4.5).

- **Help** (`helpTab.ts`) is a short tour of the user guide (`helpTour.ts`), a paragraph or two
  per area, whose `{action}` tokens render as the action's live keycaps, or "no key" when it is
  unbound, under Take the tour, which closes the dialog and starts the tour (4.29), and followed
  by a link to the full user guide. Below it, Setup (`setupStatus.ts`) checks Git
  Bash, or Git off Windows (3.15), the shell integration lines of each installed shell that takes them (3.14), and the
  hooks of each agent (3.3, one row per agent, "Codex hooks (preview)" and the like), with the
  Claude Code skill (3.13) under the Claude Code hooks row once `~/.claude` exists, each row
  reading ✓, !, or • with a short status and, where the app can fix it, a button: Install Git
  (winget or the Command Line Tools installer, or Download without either), Install or Update for the shell lines, and Install for the
  hooks, which opens that agent's hook preview (3.3) over the dialog. An agent that has not run
  on this machine reads "<agent> has not run on this machine". The skill row offers Install
  without a warning, since the hooks' session-start note already names the main commands, warns
  with Update when an older copy of the skill is installed, and shows a file without the
  `bashboard-skill: true` marker as the user's own, with no button. Install writes the file
  directly, with no preview, through the same code as `bb skill install`.
  Missing lines warn only for the default shell; other shells get the button without the warning.
  The checks rerun on each visit and after each fix. Run setup closes the dialog and opens the
  setup wizard (4.17).
- **Settings** (`settingsTab.ts`) edits every user-facing setting; see Settings tab below.
- **Accounts** (`accountsTab.ts`) shows where each code host's token comes from and manages it,
  with one card per host (4.20).
- **Shortcuts** is the shortcut guide and keybinding editor (4.5).
- **CLI** (`cliTab.ts`) lists each `bb` command and option from `cli-commands.json` (3.13) with
  its usage, what it does, and examples, each with a Copy button. Commands sit in sections (Panes,
  CI, Branches, Database, Accounts, Other, from each command's `section` field and
  `CLI_SECTIONS` in `cliReference.ts`), then Options, laid out like
  the Settings tab's: titles in a left column and a rule across the tab above each section.
- **About** (`aboutTab.ts`) shows the version, Check for updates (3.16), and links to this
  version's release notes on GitHub, the documentation, and the source.

**Settings tab.** The sections are Terminal, Dashboard, Appearance, Background, Editor, Git, Ship,
Local Browser (Windows only, 4.21), Local AI models, and Restore. A filter field above them shows
only the fields whose label, hint, group, or section holds every word typed, and hides sections
left empty.

- **Dashboard** holds Show the dashboard at launch, Peek when a terminal is waiting
  (`dashboard.peekOnWaiting`), the side choice, Left or Right, and a checkbox per element under
  five group subheadings (Start work, Sessions, Git & CI, Local services, Ambient). Each group's
  checkboxes come first, then the fields tuning its elements, each shown while its element is on:
  the Needs you options under Sessions, Ports listed under Local services, and Album art, Media
  title, and Media artist under Ambient (the clock's style and the System rows are set from those
  elements' own menus).
- **Terminal** includes a Default shell select listing the available profiles. **Editor** selects
  the preferred editor from those found (3.12), plus a custom command field. **Ship** holds the
  Overview refresh interval (4.20).
- **Appearance**'s Font family field suggests installed fonts as you type (3.17), monospace first,
  with the bundled JetBrainsMono Nerd Font Mono (3.16) leading. It stays a text field, so a name
  that is not installed or a comma-separated fallback list saves as typed; picking an entry
  replaces the whole value and saves it at once. The list loads after the tab opens.

Each change is written to settings.json through the app, so the file's comments survive. Toggles
save immediately; number and text fields save on blur or Enter; the shell arguments list (one
argument per line) saves on blur or Ctrl+Enter; sliders save shortly after the drag stops and show
the live value. Invalid input (out of range, empty, or not a number) shows an inline error and is
not saved, and a failed save shows an inline error too. When settings.json changes on disk while
the tab is open, every control except the focused one refreshes. Fields that do not apply live say
so beside the control: `dashboard.visibleOnStart` and `restore.*` apply at the next launch, and
`shell.*` applies to panes opened afterward. Warnings about the current settings appear at the top
of the tab. The Open settings.json button in the footer opens the file in the default editor, with
the note "Keyboard shortcuts are changed in the Shortcuts tab; keys that type text are added to
the "keybindings" list in settings.json."

## 4.29 Tour (`src/tourModel.ts`, `src/tourController.ts`, `src/tourCard.ts`)

A short tour that has the user press the main keys once each. It starts when the setup wizard
(4.17) closes on the first run, by any of its exits, unless `tourDone` (8) is already set, and
from Help's Take the tour (4.18) at any time. Finishing or skipping it sets `tourDone`.

It shows as one card centered at the bottom of the window, where a new terminal is still empty,
under the modals and menus. The card never takes focus, and its buttons keep focus where it was
when clicked, so each step's keys reach the focused pane, Escape included; Skip tour ends it.
The step text names actions as the Help tab's tour does (`{action}`), so it shows the live keys.

| Step | Done when |
| --- | --- |
| Split a pane (`splitRight`) | A terminal pane opens (a split with no room opens none) |
| Move between panes (`moveFocus` left) | `moveFocus` runs |
| Launch other panes (`openLaunch`, then F) | Launch picks Files, `openFiles` runs, or a Files pane opens |
| Command palette (`openPalette`) | `openPalette` runs |
| Save your setup (`openLayout`'s + Save, `openFavorite`'s + Add) | A layout is saved or a favorite added |
| The dashboard (`nextAttention`, `toggleDashboard`, section menus) | Next |
| Settings (⚙, `openSettings`; `showHelp` to replay) | The app dialog opens on Settings |

Actions count whether they come from a key or the command palette (`Workspace.onAction`). Every
step also has Next, so a step that cannot finish (Launch with no folder to open, say) does not
strand the user. A finished step shows a check mark briefly before the next one.

The last card offers to close the panes opened while the tour ran, in any tab, or keep them. When
every open pane is one of those, it keeps one, since closing a window's last pane closes the
window. Closing goes through `requestClosePane`, so a scratch pad with text still asks first.

## 4.34 Startup tips (`src/tipsModel.ts`, `src/tipController.ts`, `src/tipCard.ts`)

One short tip at launch, for the keys and features people otherwise find late. It shows when
`tips.showOnStartup` (8) is on and the launch is not the first run, which has the setup wizard and
tour (4.17, 4.29) instead. It waits for the update check, up to 8 seconds, and then 2 seconds more,
and stays away when the update banner (3.16) is up. Starting the tour hides it. The `showTip`
action, which has no default key, shows it any time, whatever the setting.

`TIPS` holds the tips in a fixed order, each with an id. Their text names actions as the tour does
(`{action}`, 4.29), so the card shows the live keys, and "Mod" reads Cmd on macOS. A tip whose
action has no key, or whose feature the OS lacks, is left out. Each launch shows the tip after
`lastTip` (the workspace field in 8), wrapping to the first, and the tip on screen becomes
`lastTip`, so the next launch moves on from wherever browsing stopped. A `lastTip` that is not
shown on this machine still places the next one by its spot in `TIPS`.

The card sits in the bottom right, under the modals and menus. It shows "Tip · n of N", previous
and next buttons that wrap, a close button that hides it for the session, and "Don't show tips at
launch", which saves `tips.showOnStartup` as false and says in a toast how to get tips back. Like
the tour card it never takes focus. After 30 seconds it fades out and closes, unless the pointer
is over it; previous or next starts the 30 seconds again. While it shows, toasts and the update
banner stack above it, through `--corner-card-height` on `:root`.

## 3.34 Window size (`src-tauri/src/window_fit.rs`)

The main window asks for 1200 by 800 logical pixels (`tauri.conf.json`). Windows and an X11
window manager shrink a window that would not fit the screen, but a Wayland compositor maps it at
the size asked for, so on a 1366 by 768 laptop the bottom edge sits off screen where no resize
can reach it. Before building the window, `create_main_window` clamps each side of its content
to 85 percent of the work area of the primary monitor (the first one when the platform names
none, as GDK on Wayland does), never above the configured size. When that leaves less than 640
by 400, the smallest size the window is usable at (1366 by 768 at 200 percent is 683 by 384
logical pixels), the window opens maximized instead, since one sized to the whole screen would
put its title bar out of reach. The margin covers the title bar, which the size leaves out,
and GDK on Wayland reporting the whole monitor as its work area, panels included. The same size
applies to a window rebuilt by crash recovery (3.22).

## 3.37 Pane registry and the `/pane` route (`src-tauri/src/pane_registry.rs`, `pane_route.rs`, `pane_reply.rs`, `pane_resolve.rs`, `keywords.rs`, `src/paneRegistryModel.ts`)

The `bb` commands that name a pane or act on what a pane holds (3.13) need to know which panes
exist, and the page owns them. The core therefore keeps a copy of the page's pane list and
answers `bb` from it, rather than asking the page a question for each query.

**Registry.** `registryEntry` in `paneRegistryModel.ts` reduces each pane to a `PaneRegistryEntry`:
its id, kind, tab name, user name and automatic title, folder, pty id, running command, ports,
agent flag, focus, collapsed state, whether a scratch pad is empty, whether its tab is on screen,
and, for a terminal, `openedByCli` and `agentsAllowed` (9.3). `RegistryPush` sends the whole
list through the `panes_set` command when the workspace starts and after every change to the
panes, their names, focus, or tabs, debounced by 200 ms and skipped when it equals the last
snapshot sent. The core (`PaneRegistry`) replaces its copy with each one, and a read never waits
on the page. The page leaves out what the core knows better, and each read lays the core's facts
over the snapshot (`pane_registry::merge`): the listening ports per pty (4.19), the agent
sessions the roster binds to a pty (3.3), which the page cannot clear, and the running command,
which is the newest non-shell child of the pane's deepest shell, else the command a `bb term`
pane was opened to run while it is busy, else the command of a program listening on one of the
pane's ports. The reads run on a thread of the caller's, since they read the process and listener
tables.

**Finding a pane.** `pane_resolve::resolve` turns a `bb` argument into one pane. A pane id (`p<n>` for
terminals, `v<n>` for other kinds) wins, then a name that equals the argument exactly, then one
that equals it ignoring case. Anything else is read as keywords (`keywords.rs`, shared with the
connection resolver of 3.36): it splits on spaces and commas, lowercases, and drops filler such as
"the" and "pane", and every keyword must match the pane's name, title, last folder of its working
directory, running command, a listening port (`3000` or `:3000`), a word naming its kind, or its tab,
a name outranking a port, then the title, the folder and the command, the kind, and the tab. The
best-scoring matches go on; a tie goes to the pane in the active tab, then to the focused pane,
and a tie that remains is an error listing up to eight matches. A command that takes terminals
only rules other kinds out. An error never repeats the argument, since an agent may pass something
sensitive where a name belongs.

**The route.** `POST /pane` is admitted like `/db` (3.3, 9.3): the per-launch token, a pane header
the core checked is live, a body of at most 1 MiB, and its own thread. The calling pane is the pty
that header names, and nothing in the body can claim another. The body is
`{ op, ... }`, and an unknown field or operation is a 400.

| Op | Request | Answer |
| --- | --- | --- |
| `list` | none | `{ panes, caller }`, the registry and the calling pane's id |
| `read` | `pane`, `lines` | `{ id, text }`: the last `lines` lines (200 by default, 1 to 2000) of the terminal's retained output (3.1), replayed on a model of the screen lines at the pty's current size (carriage returns, cursor moves within and between lines, line and character erases, and wrapping at the last column, with soft-wrapped rows joined into one line), then with the remaining escape sequences removed |
| `send` | `pane`, `text`, `enter` | `{ sent: { id } }` after typing `text` into the pty, then Enter unless `enter` is false |
| `shipPr` | `number`, `cwd` | `{ pull: { number, title, state } }` |
| `containerLogs` | `container` | `{ container: { engine, id, name } }` |
| `scratch` | `text`, `to`, `new`, `title`, `collapsed`, `tab` | `{ pad: { id, title, created, wrote } }` |
| `shot` | `url`, `pane`, `tab`, `cwd` | `{ shot: { id, path, loaded } }` |

`read` and `send` apply the access rules of 9.3 on the core, since the page only reports the
flags. `containerLogs` finds the container in the Containers snapshot (3.10) by id, a unique id
prefix of four or more hex digits, name, or keywords over its name, Compose service and project,
image, and published ports, preferring a running one among ties. `scratch` picks its pad here too: the pad
`to` names, else (with none of `new`, `collapsed`, and `tab`) an empty, expanded pad of the active tab,
the focused one first, else a new one. The status codes are 200 for an answer, 400 for a bad request
or a reason the page gave for not carrying it out, 403 for a permission refusal, and 504 when the
window does not answer.

**Page replies.** `shipPr`, `containerLogs`, `scratch`, and `shot` with a `url` end on the page,
which alone knows what it opened or found. For these the route builds the same `CliCommand` that
`/cli` builds (3.13), adds a `replyId`, emits `cli://command`, and blocks its thread on
`pane_reply::ask`, which waits up to 10 to 40 seconds depending on the op (a Ship pane may load two
pull request lists; a Containers pane waits for its first snapshot). `runCliCommand` in
`src/cliDispatch.ts` carries the command out and always sends one answer back through the
`pane_reply` command, `{ ok: true, ...fields }` or `{ ok: false, message }`, including when the
command throws, so the core never waits out a timeout on a command the page dropped. Each id
settles once. The page's message is its own text, never the agent's argument, and a failed
command's error stays in the console. When the window does not answer, the route answers 504
with "The Bashboard window did not answer."

- **`shipPr`** shows the repo's Ship pane (4.20), selects pull request `number` on the Pull
  requests tab, and answers with its number, title, and state, or says why it could not.
- **`containerLogs`** opens and follows the container's logs in the Containers pane (4.16).
- **`scratch`** appends to or opens a scratch pad (4.15) and names it when `title` is given. The
  answer's `created` says whether the pad is new and `wrote` whether any text went in.
- **`shot`** with a `url` opens a new Local Browser pane (4.21) on the address, read against `cwd`
  as `bb browse` reads one, and answers with its id once it is open; without a `url`, `pane` names
  an open Local Browser pane, else the newest one is taken. The route then waits up to 20 seconds
  for the page to finish loading and calls `browser::capture_pane`. The capture runs on the app's
  own page, clipped to the pane's iframe, since Chromium refuses a screenshot on a framed page's
  own session (4.21), so anything the app draws over the pane at that moment is in the image. The
  PNG goes to `%TEMP%\bashboard\screenshots\shot-<pane>-<time>.png`, and each capture first deletes
  that folder's own screenshots older than a day. A pane that is not on screen is refused, and a
  page still loading at the deadline is captured as it stands, with `loaded` false. On macOS and
  Linux, where there is no Local Browser, the route answers 400.

`bb` waits longer than the core for each op, so it prints the core's answer and never a dropped
connection.
