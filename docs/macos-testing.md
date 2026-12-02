# Testing a macOS preview build

The macOS port is early. These builds are ad-hoc signed, not notarized, and meant for hand
testing only. This page lists what to check and what to send back.

## Install

1. Download `Bashboard_<version>_universal.dmg` (runs on every Mac) or `_aarch64.dmg` (Apple
   silicon only). The `macOS preview` workflow uploads it as the `bashboard-macos-<target>`
   artifact on its run; when the run's prerelease box was ticked, it is also on the
   `macos-preview-<commit>` prerelease on the GitHub releases page.
2. Open the `.dmg` and drag Bashboard to Applications.
3. In Terminal, run this once, since the build is not notarized:

   ```sh
   xattr -dr com.apple.quarantine /Applications/Bashboard.app
   ```

4. Start Bashboard from Finder or the Dock, not from Terminal. A launch from Finder is what
   checks that the app picks up your shell's `PATH`.

## Not expected to work yet

- The Local Browser pane is hidden; `bb browse` opens the system browser instead.
- The dashboard's Media section is hidden.

## Checks

For each check, report pass or fail, plus what you saw if it failed.

**Launch**

1. The window opens, and the background animation runs behind the panes.
2. The first pane is your login shell (usually zsh), and its prompt looks the same as in
   Terminal. It runs as a login shell: in zsh, `[[ -o login ]] && echo login` prints `login`
   (bash: `shopt login_shell` prints `on`).
3. `command -v bb` prints a path inside `Bashboard.app`.
4. Cmd+Option+T opens the shell picker. It lists your login shell, and also zsh or bash when
   that shell isn't already your login shell, plus the other shells in `/etc/shells` (csh, dash,
   ksh, and tcsh on a stock Mac), but not `sh`.

**PATH and Claude Code**

5. `claude` starts Claude Code in a pane, and the dashboard lists that session.
6. In a pane inside a git repo, Cmd+Shift+G opens a Git pane that shows the repo's status.
   An error saying git was not found means the app didn't pick up your `PATH`.

**Keys**

7. Option+B and Option+F move back and forward by word at the shell prompt.
8. Ctrl+R starts reverse history search, Ctrl+A and Ctrl+E move to the start and end of
   the line, Ctrl+W deletes the previous word, and Ctrl+C interrupts a running command.
9. Select text in a pane, then Cmd+C copies it and Cmd+V pastes it once (not twice). Cmd+C,
   Cmd+V, Cmd+A, and Cmd+Z also work in a text field, such as the Settings tab's filter.
10. Cmd+T opens a tab, Cmd+D and Cmd+Shift+D split the pane, Cmd+Option+Arrow moves focus
    between panes, Cmd+W closes the pane (not the window), and Cmd+Shift+W closes the tab.
11. Cmd+1 and Cmd+2 switch tabs, and Cmd+Shift+] and Cmd+Shift+[ step through them.
12. Cmd+Shift+P opens the command palette, Cmd+, opens Settings, and Cmd+F opens find over a
    terminal.
13. Cmd+click on a link in terminal output opens it in your browser.
14. In Claude Code, Shift+Enter starts a new line and Esc interrupts.
15. Cmd+Q saves the workspace and quits.
16. Cmd+Ctrl+Arrow resizes the pane (the system does not take it), Cmd+Shift+Enter zooms it,
    Cmd+B toggles the dashboard, and Cmd+Ctrl+F toggles full screen.
17. In the text editor, Cmd+L opens the Line field and Cmd+S saves; in the Git pane,
    Cmd+Enter commits.

**Files and restore**

18. Right-click the empty space in a Files pane. Copy path copies a path that uses `/`, and
    Open in Finder opens the folder in Finder.
19. Make a layout with two tabs and a split, quit, and start the app again. The layout comes
    back.

**Notifications**

20. Start `claude` in a pane, give it a prompt that needs a permission, and switch to another
    app before it asks. A notification appears with the pane's title; macOS asks for permission
    the first time. Clicking it brings Bashboard forward with that pane focused.

**Accounts**

21. In Settings, Accounts, add a Bitbucket or Azure DevOps token. Quit and start Bashboard
    again; the card still shows that a token is stored.
22. In a pane, run `bb auth bitbucket` and enter a token. macOS may ask whether to allow
    Bashboard to use the Keychain. Then `bb auth bitbucket --clear` removes the token.

**Ports**

23. Run `python3 -m http.server 8765` in a pane. The Ports pane and the dashboard show port
    8765 tied to that pane, and Stop ends the server.

**Fonts**

24. The Font family field in Settings, Appearance suggests installed fonts, with monospace
    fonts such as Menlo and SF Mono listed first.

**Editors**

25. With VS Code or a JetBrains IDE installed in Applications, the editor setting lists it.
    Opening a search result opens the file at its line in that editor. The editor setting also
    lists TextEdit and any other app that declares itself a text editor (BBEdit, CotEditor,
    Xcode), each once and by its own name; VS Code and the JetBrains IDEs are not listed a
    second time. Choose TextEdit and open a file from a Files pane: it opens in TextEdit.

**Setup and code hosts**

26. Press F1. The Setup list has a Git row reading Installed. On a Mac without Apple's Command
    Line Tools, it offers Install, which opens Apple's installer.
27. With the GitHub CLI installed through Homebrew, Settings, Accounts shows it as installed
    and lists your signed-in accounts. Without it, but with Homebrew, Install GitHub CLI runs
    `brew install gh` in a new pane.

**System ports**

28. Turn on AirPlay Receiver (System Settings, General, AirDrop & Handoff). In a Ports pane,
    ports 5000 and 7000 appear only with macOS services ticked,
    dimmed, and the dashboard's port list does not count them.

**Crash recovery**

29. Open a few panes. In Activity Monitor, choose View, All Processes, Hierarchically, find the
    `com.apple.WebKit.WebContent` process under Bashboard, and Force Quit it. The window
    reloads, and every pane comes back with its shell still running.

**Database**

30. In Terminal, run `sqlite3 /tmp/bb.db 'create table t(x); insert into t values (1);'`. Open a
    Database pane (Cmd+Shift+L, then **d**), choose **New**, **Browse** to `/tmp/bb.db` in the
    file picker, and **Save**. Once it connects, type `select * from t` and press Cmd+Enter: the
    grid shows one row.

## Measurements

These need Safari's Web Inspector. In Safari, turn on Settings, Advanced, "Show features for
web developers". Then, with Bashboard running, choose Develop, then your Mac's name, then
Bashboard. Paste each snippet into the Console tab.

The snippets are the frame-time and WebGL context limit ones in
[Testing a Linux build](linux-testing.md#measurements).

**Frame time.** In Bashboard's Settings, set `backdrop.maxFps` to `0` (no cap). Run the
snippet with one pane, then again with eight terminal panes in one tab, which is the most that
use WebGL. Set `backdrop.maxFps` back to `20` when you're done.

**WebGL context limit.** Run this last: it takes the GPU contexts away from the background
and the panes, so quit and restart Bashboard afterward.

## What to send back

- Your Mac's model, chip (Apple silicon or Intel), macOS version, and display (built-in
  Retina or external).
- Which `.dmg` you used.
- Pass or fail for each check, with a screenshot of any failure.
- The two frame-time lines and the WebGL context count.
