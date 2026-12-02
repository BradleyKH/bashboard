# Shell and coding agent setup

## New panes in the current folder

A new pane opens in the focused pane's working directory.

### Git Bash on Windows

Git Bash does not report its working directory by default, so when Git Bash is the default shell,
the setup wizard offers to add these lines to `~/.bashrc`, in a block marked
`# >>> bashboard shell integration >>>` and `# <<< bashboard shell integration <<<` at the end of
the file, below any prompt framework's init line. It backs the file up to
`~/.bashrc.bashboard-backup` first, and creates `~/.bash_profile` when it is missing so login
shells read `~/.bashrc`. The Setup list in the Help tab (F1) shows whether `~/.bashrc` has the
current lines, with an Install or Update button that does the same. To add them yourself, put
these lines at the end of `~/.bashrc` (below a line such as `eval "$(starship init bash)"`):

```sh
PS0="${PS0-}"'\e]133;C\e\\'
__bashboard_prompt() {
  local status=$?
  printf '\e]133;D;%s\e\\' "$status"
  case $PWD in
    /[a-zA-Z] | /[a-zA-Z]/*) printf '\e]7;file://%s\e\\' "${PWD//%/%25}" ;;
    *) printf '\e]9;9;%s\e\\' "$(cygpath -w "$PWD")" ;;
  esac
  printf '\e]7502;aws;%s;%s\e\\' "${AWS_PROFILE-}" "${AWS_REGION:-${AWS_DEFAULT_REGION-}}"
  return "$status"
}
PROMPT_COMMAND="__bashboard_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
```

They add to `PS0` and `PROMPT_COMMAND` instead of replacing them, and hand the last command's
exit status on, so a prompt such as Starship keeps its own hooks and its error indicator.
Without them, a pane knows only the folder it started in. Any shell that emits OSC 7 works too.
The lines report the working directory as OSC 7 for any folder on a drive (`/c/...`); only Git
Bash's own folders such as `/tmp` or `/usr` go through `cygpath`, whose process start is slow in
Git Bash. They also report `AWS_PROFILE` and the region (`AWS_REGION`, else `AWS_DEFAULT_REGION`)
for the cloud badge at every prompt, so the badge is right again as soon as a nested shell exits.
The OSC 133 markers (`PS0` and the first `printf`) tell the app exactly when a command starts
and finishes, which drives each terminal's working or idle status. In a pane without them, status
follows a check of the shell's processes every 2 seconds, so it can lag by up to that long.

### zsh on macOS and Linux

zsh, the macOS default, takes the same reports through its own hooks. When the shell new panes
open with runs zsh, the setup wizard offers to add these lines to `~/.zshrc` (or
`$ZDOTDIR/.zshrc`), in the same marked block, backing the file up to `~/.zshrc.bashboard-backup`
first; the Setup list in the Help tab offers it too. To add them yourself, put them at the end of
`~/.zshrc`, below a prompt framework's init line:

```sh
__bashboard_preexec() { printf '\e]133;C\e\\'; }
__bashboard_precmd() {
  local code=$?
  printf '\e]133;D;%s\e\\' "$code"
  printf '\e]7;file://%s\e\\' "${PWD//\%/%25}"
  printf '\e]7502;aws;%s;%s\e\\' "${AWS_PROFILE-}" "${AWS_REGION:-${AWS_DEFAULT_REGION-}}"
  return $code
}
autoload -Uz add-zsh-hook
add-zsh-hook preexec __bashboard_preexec
precmd_functions=(__bashboard_precmd ${precmd_functions:#__bashboard_precmd})
```

The precmd hook is put first among the precmd functions so it reads the command's exit status
before a prompt framework's hooks run. Without the lines, a pane knows only the folder it started
in, so new panes and the Launch options open there rather than where you have since moved.

### bash on macOS and Linux

Off Windows, bash takes its own version of the lines, with no `cygpath`, in `~/.bashrc`. Panes
start bash as a login shell, which reads the first of `~/.bash_profile`, `~/.bash_login`, and
`~/.profile` that exists, and that file must source `~/.bashrc`. Ubuntu's and Debian's
`~/.profile` and Fedora's and Arch's `~/.bash_profile` already do, so the install leaves them
alone. When none of the three exists, it creates `~/.bash_profile` reading `~/.profile` and
`~/.bashrc`, as it does for Git Bash; when the first one does not mention `.bashrc`, the setup
wizard says so and leaves the fix to you. To add the lines yourself, put them at the end of
`~/.bashrc`:

```sh
if ((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 404)); then
  [[ ${PS0-} == *'\e]133;C\e\\'* ]] || PS0="${PS0-}"'\e]133;C\e\\'
  __bashboard_marks=1
fi
__bashboard_prompt() {
  local status=$?
  [[ -n ${__bashboard_marks-} ]] && printf '\e]133;D;%s\e\\' "$status"
  printf '\e]7;file://%s\e\\' "${PWD//%/%25}"
  printf '\e]7502;aws;%s;%s\e\\' "${AWS_PROFILE-}" "${AWS_REGION:-${AWS_DEFAULT_REGION-}}"
  return "$status"
}
[[ ${PROMPT_COMMAND-} == *__bashboard_prompt* ]] || PROMPT_COMMAND="__bashboard_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
```

They add themselves to `PS0` and `PROMPT_COMMAND` only once, so a `~/.bashrc` read twice at login
still sends each report once. The OSC 133 markers need `PS0`, which arrived in bash 4.4. The bash
that ships with macOS is 3.2, so there the lines report the folder and the AWS context only, and a
pane's working or idle status comes from the check of its processes every 2 seconds. A newer bash
from Homebrew sends both.

### fish on macOS and Linux

fish reads every `.fish` file in `~/.config/fish/conf.d` (or `$XDG_CONFIG_HOME/fish/conf.d`), so its lines
are a file of their own, `bashboard.fish`, which the setup wizard and the Setup list in the Help
tab create or update. A file of that name that does not start with the Bashboard comment is yours,
and the install leaves it alone. To add the lines yourself, save them as
`~/.config/fish/conf.d/bashboard.fish`:

```fish
# Bashboard shell integration: reports the folder and command status to Bashboard panes.
# fish 4 and later mark commands themselves, so only fish 3 sends the OSC 133 markers here.
if string match -qr '^[0-3]\.' -- $FISH_VERSION
    function __bashboard_preexec --on-event fish_preexec
        printf '\e]133;C\e\\\\'
    end
    function __bashboard_postexec --on-event fish_postexec
        printf '\e]133;D;%s\e\\\\' $status
    end
end
function __bashboard_prompt --on-event fish_prompt
    set -l region $AWS_REGION
    test -n "$region"; or set region $AWS_DEFAULT_REGION
    printf '\e]7;file://%s\e\\\\' (string replace -a % %25 -- $PWD)
    printf '\e]7502;aws;%s;%s\e\\\\' "$AWS_PROFILE" "$region"
end
```

fish 4.0 and later send the OSC 133 command markers on their own, so the lines send them only
under fish 3, and each command is marked once either way. Every fish version gets the folder as
OSC 7 and the AWS context from the lines.

## PowerShell, Windows PowerShell, and Command Prompt

On Windows, besides Git Bash, a pane can run PowerShell 7, Windows PowerShell, and Command Prompt. Each
is offered only when its program is installed, and Command Prompt is always available. PowerShell
7 (`pwsh.exe -NoLogo`) is found on `PATH` or at `%ProgramFiles%\PowerShell\7\pwsh.exe`. Windows
PowerShell (`powershell.exe -NoLogo`) is found at
`%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe`. Bashboard looks once per run, so
restart it after installing PowerShell 7. Set `shell.defaultProfile` to `gitBash`, `pwsh`,
`powershell`, or `cmd` to choose what a plain split runs, and press Alt+Shift+T to split with a
shell of your choice. A terminal's shell is saved with the workspace and restored on relaunch;
terminals not running Git Bash show a badge in the dashboard.

Command Prompt reports its folder automatically: Bashboard sets its `PROMPT` to emit the working
directory (OSC 9;9) ahead of your own `PROMPT`, so new panes open in the same folder. cmd cannot
emit the OSC 133 markers, so its working or idle status comes from the check of the shell's
processes every 2 seconds.

PowerShell 7 and Windows PowerShell report their folder the same way, with nothing to set up:
Bashboard starts them with `-NoExit -EncodedCommand`, running a few lines after your profile that
wrap whatever `prompt` it left you with (a Starship or oh-my-posh prompt included) and emit the
working directory (OSC 9;9) and the AWS context for the cloud badge ahead of it, following Microsoft's
[Windows Terminal shell integration](https://learn.microsoft.com/en-us/windows/terminal/tutorials/shell-integration)
guidance. Your profile is never changed, and since execution policy applies to script files
rather than to a command on the command line, it works even where the policy keeps the profile
from loading.

The wrapper leaves out the OSC 133 markers from Microsoft's example. Bashboard uses the markers
exclusively once a pane emits any of them, and PowerShell has no reliable hook for the
command-started marker (`C`), so a pane emitting only the others would show as idle while a
command runs. Like Command Prompt, a PowerShell pane's working or idle status comes from the
check of the shell's processes every 2 seconds.

## Claude Code hooks

Hooks install per agent: each detected coding agent gets its own button in the dashboard footer
("Install <agent> hooks") and its own entry in the setup wizard's Coding agents step and the Setup
list. [Codex](#codex-hooks-preview) and [Copilot](#copilot-hooks-preview) are a preview; the rest
of this section describes Claude Code.

The install adds Bashboard's own hook entries beside whatever hooks you already have; it never
removes, reorders, or changes hooks it did not write.

Without hooks, Bashboard learns a Claude session's state from its session file. Hooks add what
the file cannot: a `waiting` status when Claude needs you, and exact transitions as they
happen. They map to status like this:

| Event | Effect |
| --- | --- |
| `SessionStart` | Binds the session to its pane and tells Claude about `bb` |
| `UserPromptSubmit` | `busy` |
| `Notification` | `waiting` (permission prompt or idle prompt) |
| `Stop` | `idle`, shown as `done` until you focus that pane; still `busy` while background agents it started are running |
| `SubagentStop` | `busy` again when a background agent finishes, since Claude picks back up on its own |
| `SubagentStart` | No status change |
| `SessionEnd` | Unbinds the session |

Without hooks, a terminal can still show working, waiting, and done when the program reports its
own status: Claude Code 2.1.295 or later and Codex write it into the terminal once the terminal
answers their probe. That needs the terminal's reply to reach the program, which works on macOS
and Linux; on Windows the reply does not reach the program, so status comes from hooks. Either way, the
dashboard's session details (model, context, and resume) still need hooks.

Each pane's shell has `BASHBOARD_HOOK_URL`, `BASHBOARD_HOOK_TOKEN`, and `BASHBOARD_PANE_ID` set,
and the hook program, `bb hook claude`, posts the event to the app with the pane id, which binds
the session to its pane. It does nothing outside a Bashboard pane, so the same global hooks are
harmless in Windows Terminal or VS Code. It also does nothing once the Bashboard that opened the
pane has exited, so a program that kept a pane's environment (an editor first started from a
pane, say) never sends your prompts to whatever takes over that Bashboard's port. The hooks need
no Git Bash: they run a small program, not a shell script.

Open the dashboard and click **Install Claude Code hooks**, use the Coding agents step of the
setup wizard, or click Install beside Claude Code hooks in the Setup list of the Help tab (F1). The
install shows the entries it will add and writes only after you confirm; **Show every change to
the file** expands a diff of the whole file as it will be written (**Show the new file** when there
is none yet), so nothing changes out of sight. Before overwriting an existing file, it saves it
beside the original with `.bashboard-backup` appended (`~/.claude/settings.json.bashboard-backup`),
replacing the copy from any earlier install, and the confirmation and the message after it name
that copy. The rewrite keeps the file's own indentation and line endings. It copies `bb.exe` from the
install folder to `~/.claude/hooks/bashboard-hook.exe` (on macOS and Linux, `bb` to
`~/.claude/hooks/bashboard-hook`) and appends one group per event to
`~/.claude/settings.json`; your existing hooks are left untouched, and an event that already has
the Bashboard hook is skipped (a Bashboard hook with a different command is rewritten in place).
It also deletes a leftover `~/.claude/hooks/bashboard-hook.sh`. If `settings.json` has comments or other
non-JSON syntax, the install refuses and changes nothing. The button appears only when Claude Code
has run on this machine (`~/.claude` exists when Bashboard starts) and is hidden once everything
is installed. Claude sessions started after the install report `waiting`.

The hook program carries a version. When the hooks are registered but the installed program is
older than the app's (or has no version), or the registered entries run an older command, the
button reads **Update Claude Code hooks** and the Setup list shows that the hooks are out of date.
The confirmation names the program's old and new versions, and shows each entry it rewrites as
the lines it removes and adds, apart from any entries it adds. Entries that change the same way
are shown once under all their event names. Updating changes only what is out of date. A program
from a newer Bashboard counts as installed and is never replaced by an older one. The preview,
backup, and versioning work the same way for the Codex and Copilot hooks below.

To add them by hand, copy `bb.exe` from the install folder to
`~/.claude/hooks/bashboard-hook.exe` (on macOS and Linux, `bb` to `bashboard-hook`, and drop
`.exe` from the command below) and add this group to the `SessionStart`,
`UserPromptSubmit`, `Notification`, `Stop`, `SubagentStart`, `SubagentStop`, and `SessionEnd` arrays under `hooks` in
`~/.claude/settings.json`:

```json
{ "hooks": [ { "type": "command", "command": "~/.claude/hooks/bashboard-hook.exe hook claude", "timeout": 5 } ] }
```

### Usage limits and your status line

The Claude Code install also changes the `statusLine` setting in `~/.claude/settings.json`, so
Bashboard can show your subscription's 5-hour and weekly limits in the dashboard's Needs you list,
and each session's context window on its Panes card (see the [user guide](user-guide.md#dashboard)). Claude Code hands its status line command a JSON
document on every update, and the usage numbers are in it. Claude Code runs only one status line
command, so the install wraps yours instead of adding a second. If you have a status line command,
say `bash ~/.claude/statusline.sh`, it becomes

```json
"statusLine": { "type": "command", "command": "~/.claude/hooks/bashboard-hook.exe statusline claude 'bash ~/.claude/statusline.sh'" }
```

Your command still runs with the same input, and its output and exit code pass through, so your
status line looks the same. The hook program reads the numbers on the way past and sends them to
Bashboard only when it runs inside a Bashboard pane; elsewhere it just runs your command. If you
have no status line, the install adds the wrapper alone, which prints nothing, so your status
line stays empty. The preview lists the change under `statusLine`. Other fields in the setting,
such as `padding`, are left as they are; a status line of a type other than `command` is not
touched, and neither is a `statusLine` command that mentions `bashboard-hook` in a form the
install does not recognize. Installing again rewrites the program's path if it has moved and
keeps your command. Claude Code includes limits in its input only for a subscription login, and
only once a response has carried them, so an API key shows no usage.

Bashboard has no uninstall, so to put your status line back, edit `~/.claude/settings.json` by
hand. Take the text inside the single quotes after `statusline claude`, turn each `'\''` in it
back into `'`, and make that the `command`. For the example above, the original is
`bash ~/.claude/statusline.sh`. When the wrapper has no quoted command, delete the `statusLine`
setting.

Codex needs no change: Bashboard reads its limits from the session file Codex writes, while the
Panes section or the Needs you list is shown. Codex reports limits only for a subscription login;
an API key reports none. Copilot reports no usage limits.

## Telling an agent about `bb`

An agent running in a pane can use the [pane CLI](user-guide.md#pane-cli) as any shell can, but
it only reaches for `bb` when it knows the command exists. With an agent's Bashboard hooks
installed (Claude Code, Codex, or Copilot), each session started in a pane learns it at session
start: the `SessionStart` hook adds a short note to the agent's context naming `bb term`,
`bb browse`, `bb edit`, `bb scratch`, `bb pr size`, `bb ci`, and `bb help`. The hook runs again
when a session resumes, and for Claude Code and Codex when it clears or compacts, so the note
outlasts a cleared or compacted context. Sessions outside a pane get nothing. Turn it off with
`terminal.announceBb` in [Settings](settings.md#terminal), the "Tell agents about bb" toggle.

For more than that note, or without hooks, add a few lines to your global `~/.claude/CLAUDE.md`
(or the `AGENTS.md` another agent reads):

```markdown
## Bashboard

When `BASHBOARD_PANE_ID` is set, I am running in a Bashboard pane, and `bb` drives the app:
`bb term --tab -- <command>` runs a long-lived command (a dev server, a test watcher) in its own
tab, `bb browse <port>` shows a local page such as that dev server, `bb edit <path>:<line>`
opens a file in the editor, and `<command> | bb scratch` shows output in a scratch pad.
`bb help` lists the rest.
```

Claude Code can also learn `bb` from a skill, which loads when it is relevant instead of sitting
in every conversation. Click Install skill in the setup wizard's Coding agents step, click
Install beside Claude Code skill in the Setup list of the Help tab (F1), or run
`bb skill install` in any terminal, to write it to
`~/.claude/skills/bashboard/SKILL.md`. It covers the pane commands, `bb pr size`, `bb ci`,
`bb worktree new`, and `bb db`: before committing, check the branch with `bb pr size` and propose
a split when it is over the threshold; after a push, wait for CI with `bb ci wait`, and when it
fails read `bb ci log` and fix the cause; offer database credentials found in a repo to the
Database pane with `bb db add` or `bb db import`, and query only connections you opened to agents.
Re-running or canceling a pipeline stays refused until you turn on `ship.cliWrites` in
[Settings](settings.md#ship), and the skill tells the agent not to work around that. The Setup
row shows Update when a newer Bashboard brings a newer skill, and running the command again
updates it too, or says it is already up to date. Either way only a file that carries the marker
`bashboard-skill: true` is replaced; otherwise the row leaves it alone and the command stops
with an error, so a skill of your own with that name is safe. `bb` writes under `HOME`, or
`USERPROFILE` when `HOME` is unset; the Setup row writes to the same `.claude` folder as the
Claude Code hooks.

## Agent hooks

Claude Code's hooks are described [above](#claude-code-hooks). Codex and Copilot use the same
hook program, `bb hook <agent>`, installed as `bashboard-hook.exe` (`bashboard-hook` on macOS and
Linux) in each agent's `hooks/` folder; it does nothing outside a Bashboard pane. Each install shows what it will write, and
writes only after you confirm. An agent's button appears only when its home
folder exists when Bashboard starts (for Copilot, once the CLI has run a session and created
`~/.copilot/session-state`), and is hidden once everything is installed.

### Codex hooks (preview)

The install copies the hook program to `~/.codex/hooks/bashboard-hook.exe` and merges one group per
event (`SessionStart`, `UserPromptSubmit`, `PermissionRequest`, `PostToolUse`, `Stop`,
`SessionEnd`, and `Interrupt`) into `~/.codex/hooks.json`, leaving your existing hooks untouched.
When `CODEX_HOME` is set, that folder is used instead of `~/.codex`.

Codex asks you to trust new hooks the next time it starts, and runs them only after you do. Until
then the Setup list shows "Installed, not yet trusted". An update that changes the hooks' command
makes Codex ask again; one that replaces only the hook program keeps the trust, since Codex trusts
the entries in `hooks.json`, not the program. The `SessionStart` hook adds the
[note about `bb`](#telling-an-agent-about-bb) to the session's developer context.

### Copilot hooks (preview)

The install copies the hook program to `~/.copilot/hooks/bashboard-hook.exe` and writes the whole of
`~/.copilot/hooks/bashboard.json`, a file Bashboard owns, for the events `SessionStart`,
`UserPromptSubmit`, `Notification`, `PostToolUse`, `Stop`, and `SessionEnd`. When `COPILOT_HOME` is
set, that folder is used instead of `~/.copilot`. The `SessionStart` hook adds the
[note about `bb`](#telling-an-agent-about-bb) to the session's context, which needs Copilot CLI
1.0.11 or later.

### Reporting a problem with an agent

Set `BASHBOARD_HOOK_LOG` to a file path in the environment Bashboard starts from, and the hook
program appends every raw payload it receives to that file, each under a line with a timestamp and
the agent's name. Attach a few of those entries, the agent's version, and a few lines of its
transcript (with anything private redacted) to an issue from the agent report template.

## Code hosts

The Ship pane shows a repo's pipeline runs, job logs, and open pull requests. It reads them from
the code host's API with a sign-in you already have, so each host needs a one-time setup. Bashboard
never runs a sign-in flow of its own and keeps tokens in memory only; the only things it stores are
a Bitbucket API token and a personal access token for each Azure DevOps organization, in Windows
Credential Manager, the macOS Keychain, or the Linux keyring (see
[Tokens on Linux](#tokens-on-linux)). Open the pane from any pane's kind menu (see
the [user guide](user-guide.md#ship-pane)); when something is missing, the pane shows the same
steps with buttons that do them.

The dialog's **Accounts** tab is the place to do the setup below. It has a card for each code
host showing where its token comes from (never the token itself), and buttons for signing in,
switching or removing an account, signing out of GitLab, and adding, replacing, or removing a
Bitbucket token or an Azure DevOps token. It lists the hosts it detected on this machine first and
folds the other public hosts under **More hosts**. Open it
from the **Accounts** button in the Ship pane's bar, from a Ship notice's buttons, or from the
command palette ("Manage code host accounts"). Each step below also has a command that does the
same from a terminal.

### GitHub

Bashboard reads GitHub through the GitHub CLI, then falls back to Git Credential Manager's token.

1. Install the GitHub CLI. In the Accounts tab, the GitHub card's **Install GitHub CLI** runs
   `winget install --id GitHub.cli -e` in a terminal pane (`brew install gh` on macOS and Linux,
   when Homebrew is installed; otherwise use your distro's package or the CLI's install page, which
   the card links to). You can run that command yourself, or use the installer from
   [cli.github.com](https://cli.github.com). Restart any terminals that were
   open, so they see it.
2. Sign in. In the Accounts tab, choose **Sign in** on the GitHub card; it closes the dialog and
   runs `gh auth login --hostname github.com --web` in a terminal pane, where you follow the
   prompts in your browser. From a terminal, run `gh auth login`, choose GitHub.com (or GitHub
   Enterprise Server), HTTPS, and sign in with a browser; for an Enterprise Server host, run
   `gh auth login --hostname <host>` instead.
3. Check. The card lists the signed-in accounts and the active one, and **Test** asks GitHub who
   the token belongs to and which scopes it has. From a terminal, run `gh auth status`.

A host you are signed in to with `gh` is recognized without any setting, and gets its own card in
the Accounts tab. A GitHub Enterprise Server host that `gh` is not signed in to needs an entry in
`ship.hosts` (see [Settings](settings.md#ship)); it then gets a card too.

**Several accounts.** Choose **Sign in another account** on the card, or run `gh auth login` again
for each account. **Make active** on an account's row does what `gh auth switch --hostname <host>
--user <user>` does, and **Sign out** (after a confirmation) does what `gh auth logout --hostname
<host> --user <user>` does; signing out removes the account from the GitHub CLI for every app that
uses it. The pane's bar then shows "as @name", and you pick the account a repo uses from that
button, whose menu also has **Manage accounts**. Or run
`git config credential.username <user>` in the repo, which is what the pick does. The same setting
stops Git Credential Manager asking which account to use on every push, so one choice serves both.
Without it the repo follows whichever account `gh auth switch` last chose, and the button is shown
in a warning color to say so.

**Environment tokens.** If `GH_TOKEN` or `GITHUB_TOKEN` is set in the environment Bashboard was
launched from (for an Enterprise Server host, `GH_ENTERPRISE_TOKEN` or `GITHUB_ENTERPRISE_TOKEN`),
`gh auth status` and `gh` in a terminal act as that token's account. The Ship pane still uses the
account **Make active** or `gh auth switch` chose, and **Make active** and **Sign out** on the
Accounts tab work as usual; the GitHub card notes which variable is set.

**Troubleshooting.**

- **"Single sign-on needs authorizing."** The organization requires SSO. Use **Authorize** in the
  pane, which opens GitHub's page for authorizing the token for that organization, then retry.
- **A repo shows "not found".** Under the wrong account, GitHub answers "not found" for a private
  repo. Pick the account that has access from the pane's account button.
- **"GitHub CLI isn't installed" right after installing it.** Bashboard looks in the CLI's install
  folders too, so the pane finds it, but a terminal that was open before the install does not have
  it on its `PATH`. Open a new pane.

### Bitbucket Cloud

Bitbucket has no official command line tool, and Git Credential Manager's Bitbucket sign-in cannot
read pipelines or pull requests, so Bashboard uses a Bitbucket API token. Only Bitbucket Cloud
(bitbucket.org) is supported; Bitbucket Data Center is not.

1. Open [id.atlassian.com/manage-profile/security/api-tokens](https://id.atlassian.com/manage-profile/security/api-tokens).
   You can also get there from Bitbucket: your profile picture, **Account settings**, the
   **Security** tab, then **Create and manage API tokens**.
2. Choose **Create API token with scopes**.
3. Name it "Bashboard" and set an expiry. Note the date, since the token stops working then. Choose
   **Next**.
4. Choose **Bitbucket** as the app, then **Next**.
5. Tick each scope in the table below, then **Next**.
6. Choose **Create token** and copy the token. It is shown once and cannot be read again.
7. In the Accounts tab, choose **Add token** on the Bitbucket card, paste the token into the
   field, and choose **Save**. The field hides what you type. Or, in a terminal, run
   `bb auth bitbucket` and paste the token when asked; the input is hidden there too.
8. Choose **Test** on the card to confirm Bitbucket accepts it; the result names the login, or the
   scope the token lacks.

| Scope | What it is for |
| --- | --- |
| `read:repository:bitbucket` | Find the repository |
| `read:pullrequest:bitbucket` | List pull requests |
| `read:pipeline:bitbucket` | List pipeline runs, steps, and logs |
| `write:pipeline:bitbucket` | Optional: re-run and stop pipelines |
| `read:user:bitbucket` | Tell which pull requests are yours or await your review |

Every scope but `write:pipeline:bitbucket` is required: without `read:user:bitbucket`, for example,
the pull request list reports the missing scope instead of loading. Without `write:pipeline:bitbucket`, Re-run and Cancel report that the token is missing it.
When a request needs a scope the token lacks, the pane's message names it: "This token is missing
the `<scope>` scope." Scopes cannot be added to an existing token, so make a new one with the full
list and store it with **Replace token** on the Bitbucket card (or `bb auth bitbucket`). A running
Bashboard picks the replacement up at once; no restart is needed.

**Where it goes.** The token is saved for this machine only; see
[Where tokens are stored](#where-tokens-are-stored).

**Renewing.** When the token expires, the pane says Bitbucket rejected it. Make a new one with the
steps above and choose **Replace token** on the card, or run `bb auth bitbucket` again; either
replaces the stored one.

**Rate limits.** Bitbucket allows 1,000 requests an hour per user, so Bashboard polls Bitbucket more
slowly than GitHub, and pull request checks are fetched again only when a pull request changes.

### GitLab

Bashboard reads GitLab through the GitLab CLI (`glab`), then falls back to Git Credential Manager's
token. It serves gitlab.com and self-managed GitLab hosts, and its pane says "merge request" where
GitHub says "pull request".

1. Install the GitLab CLI. In the Accounts tab, the GitLab card's **Install GitLab CLI** runs
   `winget install --id GLab.GLab -e` in a terminal pane (`brew install glab` on macOS and Linux,
   when Homebrew is installed; otherwise use your distro's package or the CLI's install page, which
   the card links to). Restart any terminals that were open, so
   they see it.
2. Sign in. In the Accounts tab, choose **Sign in** on the GitLab card; it closes the dialog and
   runs `glab auth login --hostname gitlab.com` in a terminal pane, where you follow the prompts.
   From a terminal, run `glab auth login --hostname <host>`.
3. Check. The card names the signed-in user, and **Test** asks GitLab who the token belongs to.

A self-managed host listed in `glab`'s config is recognized without any setting, and gets its own
card. One that `glab` is not signed in to needs an entry in `ship.hosts` naming it `gitlab` (see
[Settings](settings.md#ship)).

**Signing out.** **Sign out** on the card (after a confirmation) runs `glab auth logout --hostname
<host>`; it removes the sign-in for every app that uses the GitLab CLI.

**Scopes.** Re-run and Cancel need a token with write access to the API (the `api` scope, which a
`glab auth login` token has). A read-only token (`read_api`) lists pipelines, jobs, logs, and merge
requests, and refuses those two. A merge request's approvals and pipeline status appear one poll
after the list does.

**Troubleshooting.** "GitLab CLI isn't installed" right after installing it has the same cause and
fix as [the GitHub CLI's](#github): open a new pane.

### Azure DevOps

Bashboard serves Azure DevOps Services (dev.azure.com). A clone URL from `dev.azure.com`,
`ssh.dev.azure.com`, `vs-ssh.visualstudio.com`, or `<org>.visualstudio.com` reads as the same host.
Azure DevOps Server is not served. Each organization has its own token, so the pane looks for one
for the organization the repo is in, trying these in order and using the first that yields one:

1. A personal access token (PAT) stored for the organization, which the Accounts tab and `bb auth
   azure-devops <org>` save.
2. The `AZURE_DEVOPS_EXT_PAT` environment variable, which holds one PAT for every organization.
3. The Azure CLI: `az login` makes an Entra token, and the pane asks `az` for one.
4. Git Credential Manager's credential for the organization, a PAT or an Entra token.

A PAT is sent as Basic credentials and an Entra token as Bearer. PATs are per organization because
a PAT made for "All accessible organizations" stops working on January 27, 2027. A stored or
environment PAT that Azure DevOps refuses is reported as rejected; the pane does not pass over it
for the Azure CLI, so a stale PAT never hides behind another identity.

To make and store a PAT:

1. Open `https://dev.azure.com/<org>/_usersSettings/tokens`, or choose **Open the token page** on
   the Azure DevOps card, and choose **New Token**.
2. Name it "Bashboard", pick the organization and an expiry. Note the date, since the token stops
   working then.
3. Choose **Custom defined scopes** and tick each scope in the table below.
4. Choose **Create** and copy the token. It is shown once and cannot be read again.
5. In the Accounts tab, choose **Add token** on the Azure DevOps card, type the organization, paste
   the token into the password field, and choose **Save**. Or, in a terminal, run `bb auth
   azure-devops <org>` and paste the token when asked; the input is hidden there too, and it also
   reads standard input. `bb auth azure-devops <org> --clear` removes it. The command works in any
   terminal, not only a Bashboard pane.
6. Choose **Test** on the card. It checks each organization you have a stored token for, and each
   one a Ship pane or pinned repo is in, and shows the name the token signs in as, or the error.

| Scope | What it is for |
| --- | --- |
| Code (Read) | Find the repository and list pull requests |
| Build (Read & execute) | List builds, jobs, and logs, and Cancel and Re-run builds |

Reading builds alone needs only Build (Read); Cancel and Re-run report that the token is missing
Build (Read & execute) when it has less. Scopes cannot be added to an existing token, so make a new
one with the full list and store it with **Replace** on the organization's row (or `bb auth
azure-devops <org>` again). A running Bashboard picks the replacement up at once.

**Where it goes.** Each organization's token is saved for this machine only; see
[Where tokens are stored](#where-tokens-are-stored).

**Environment variable.** Bashboard reads the environment it was started with, so set
`AZURE_DEVOPS_EXT_PAT` where its launcher sees it and restart Bashboard. On Windows, make it a user
environment variable (System Properties, Environment Variables, or
`setx AZURE_DEVOPS_EXT_PAT <token>`). On macOS, an app opened from the Dock does not read shell
profiles, so run `launchctl setenv AZURE_DEVOPS_EXT_PAT <token>` (it lasts until restart). On
Linux, add it to `~/.profile` or a file in `~/.config/environment.d/` and log in again. A variable set only in another
tool's configuration, such as another terminal's profile, an IDE's run settings, or a pipeline
file, does not reach Bashboard.

**Azure CLI and Git Credential Manager.** With `az login`, an organization in another tenant is
answered as if you had no access; run `az login --tenant <tenant>`. Git Credential Manager serves a
PAT or, when `credential.azreposCredentialType` is `oauth`, an Entra token; either works.

**Re-run.** Azure DevOps re-runs a finished build's failed stages only, so the pane offers Re-run
failed and not a plain Re-run.

**Renewing.** When a token expires, the pane says Azure DevOps rejected it. Make a new one and
choose **Replace** on the organization's row, or run `bb auth azure-devops <org>` again.

### Where tokens are stored

The Accounts tab and `bb auth` save each token for this machine only, under a name:
`bashboard:bitbucket.org` for Bitbucket, and `bashboard:dev.azure.com/<org>`, with the organization
lowercased, for each Azure DevOps organization.

- On Windows, a Windows Credential Manager generic credential with that name (an Azure DevOps one
  has the user name `x-azure-devops-pat`). Check with `cmdkey /list:bashboard:*`.
- On macOS, a generic password in the login Keychain with the service `bashboard` and that name as
  the account. `security find-generic-password -s bashboard -a <name>` prints the item without its
  password.
- On Linux, a keyring item with the attributes `application bashboard` and `target <name>`. Check
  with `secret-tool search application bashboard` (from `libsecret-tools`), or see
  [Tokens on Linux](#tokens-on-linux) for the file used when no keyring runs.

Remove a token with **Remove token** on the Bitbucket card or **Remove** on an Azure DevOps
organization's row (after a confirmation), or with `bb auth bitbucket --clear` or
`bb auth azure-devops <org> --clear`; `bb auth` works in any terminal, not only a Bashboard pane.
Bashboard sends each token only to its own host and writes it nowhere else. The Accounts tab never
shows a token again after you save it; its field is the one place a token is typed into the app,
and it is emptied when you save, cancel, or close the dialog.

**Keychain access on macOS.** `bb` is a separate program from the app, so macOS may ask you to
allow Keychain access the first time `bb auth` changes a token the app stored, or the app reads one
`bb` stored, and again after an update, since preview builds are ad-hoc signed. Choose **Always
Allow**.

### Tokens on Linux

Bashboard and `bb auth` keep tokens in the system keyring through the Secret Service API, which
GNOME Keyring, KWallet, and KeePassXC provide. A locked keyring may ask for its password when
Bashboard first reads or saves a token. With no keyring running (a minimal window manager, a
headless session), the first save from the Accounts tab asks whether to keep tokens in
`~/.local/share/bashboard/credentials.json` instead (`$XDG_DATA_HOME/bashboard/` when that is set).
The file and its folder are readable only by you (`0600` and `0700`). **Allow** turns on
`linux.allowFileCredentials` (see [Settings](settings.md#linux)); later saves go to the file
without asking. With the setting off, a save from the Accounts tab asks again instead of writing
the file, and tokens already in it stay readable until you remove them or move them to a keyring.

`bb auth` cannot read the setting, so it goes by the file instead: with no keyring it writes to the
file whenever the file exists, whatever the setting says, and refuses when it does not. So allow
the file from the Accounts tab first, or start a keyring. To stop `bb` writing there too, delete
the file once its tokens are moved or removed.

Each stored token on the Accounts tab says whether it is in the keyring or in a file, and once a
keyring is running, **Move to keyring** moves the file's tokens into it and removes them from the
file.

## AppImage on Linux

An AppImage has no applications-menu entry of its own. The first time Bashboard runs from one
(and no `~/.local/share/applications/bashboard.desktop` exists), a toast offers to add it:
**Add** writes that file, adds **Open in Bashboard** to the right-click menu on folders in Dolphin
(KDE) and Nemo (Cinnamon), and copies the icon to `~/.local/share/icons` (`$XDG_DATA_HOME`
replaces `~/.local/share` when it is set). The
offer appears once, and ignoring the toast declines it. To add the entry later, write that
desktop file yourself with `Exec` naming the AppImage; the `.deb` and `.rpm` packages install
their own.
