# User guide

- [Tabs](#tabs)
- [Panes](#panes)
- [Relaunch and recovery](#relaunch-and-recovery)
- [Scratch pads](#scratch-pads)
- [Files panes](#files-panes)
  - [Dragging paths onto terminals](#dragging-paths-onto-terminals)
  - [Pins](#pins)
- [Git pane](#git-pane)
  - [Branches tab](#branches-tab)
  - [New worktree](#new-worktree)
- [Ship pane](#ship-pane)
  - [Overview](#overview)
  - [A repo's view](#a-repos-view)
  - [Runs on a terminal's branch](#runs-on-a-terminals-branch)
- [Code search](#code-search)
- [Dashboard](#dashboard)
  - [Layouts](#layouts)
  - [Containers](#containers)
  - [Ports](#ports)
- [Local Browser](#local-browser)
- [Database pane](#database-pane)
  - [Connections](#connections)
  - [Schema tree and the editor](#schema-tree-and-the-editor)
  - [History](#history)
  - [Results](#results)
  - [Connections from a repo and from agents](#connections-from-a-repo-and-from-agents)
  - [Opening a database from elsewhere](#opening-a-database-from-elsewhere)
- [Codex, Copilot, and local AI models (preview)](#codex-copilot-and-local-ai-models-preview)
  - [Local AI models](#local-ai-models)
- [Attention and status](#attention-and-status)
- [Cloud context chip](#cloud-context-chip)
- [Command palette](#command-palette)
- [Sessions](#sessions)
- [Find and links](#find-and-links)
- [Text size](#text-size)
- [Background and effects](#background-and-effects)
- [Help, settings, and shortcuts](#help-settings-and-shortcuts)
  - [Tips](#tips)
- [Pane CLI](#pane-cli)
- [Keys on macOS](#keys-on-macos)

This guide names the Windows keys, which Linux shares. On macOS the app's keys move onto Cmd and
every Ctrl and Option chord goes to the shell; see [Keys on macOS](#keys-on-macos). The Shortcuts
tab (F1, then Shortcuts) always shows the keys for the machine you are on. Menus name each
system's own places too: Open in File Explorer reads Open in Finder on macOS and Open in File
Manager on Linux, and Delete sends files to the Trash there.

## Tabs

A tab holds its own arrangement of panes. The tab strip across the top appears when there are
two or more tabs. Each tab shows a status dot, its title, and a close button on hover; the active
tab is marked, and a tab pulses when one of its terminals needs you. Click a tab to switch to it,
double-click to rename it (an empty name follows the focused terminal's title), and drag to
reorder. The "+" button adds a tab. Hold a dragged pane over a tab for half a second to switch
to it, so the pane can dock there.

To move a pane into a tab of its own, right-click its title strip and choose Move to new tab, or
drag its title strip (or its dashboard card) onto the tab strip past the last tab and drop it
there. Either way the new tab opens with just that pane. With a single tab there's no strip to drop
on, so use the menu item. Neither works for a pane already alone in its tab. A favorite or recent folder dropped in the same spot opens a new tab with a terminal there.

Ctrl+Shift+T opens a new tab and Ctrl+Shift+W closes the current one (it asks first when a
terminal there is busy or a scratch pad there has text). Ctrl+Tab and Ctrl+Shift+Tab move to the next and previous tab,
Ctrl+Alt+1 through Ctrl+Alt+8 switch to that tab, and Ctrl+Alt+9 switches to the last one.
Switching tabs is animated: the tab you leave recedes as the next one rises into place. Turn
off Tab transition in the Appearance section of Settings to switch instantly.

Your other tabs can stay in view: each floats behind the active tab as a small, dimmed
cluster of its panes, drifting slowly around the window, with live pictures of its terminals.
A tab that needs you drifts forward and brightens, and an idle one sinks back. Switching tabs
pulls the new tab forward out of its cluster and sends the one you left back into its own. Turn
on Show other tabs in background in the Appearance section of Settings, or bind the
`toggleBackgroundTabs` action to a key in the Shortcuts tab.

Bashboard runs as one window. Launching it again while it is running brings that window to the
front instead of starting a second copy; launched from a shell or a folder (for example
`start bashboard` in Git Bash, or the exe run from Explorer's address bar), it also opens a new
tab in that folder. The Start menu and taskbar shortcuts just bring the window forward.

The installer also adds **Open in Bashboard** to Explorer's right-click menu, on a folder, a
drive, or the empty space inside a folder. It opens a new tab in that folder, starting Bashboard
first if it isn't running. On Windows 11 it is under **Show more options** (or Shift+F10).

On Linux, the packages (and the AppImage, once you accept its menu entry) add **Open in
Bashboard** to the right-click menu on a folder in Dolphin (KDE) and Nemo (Cinnamon). Nautilus,
Thunar, and Caja have no such menu a package can add to; there, open a folder with `bashboard
<folder>` from a shell, or choose Bashboard under the file manager's open-with-another-app list.
Bashboard never makes itself the default app for opening folders.

## Panes

Ctrl+Shift+Right, Down, Left, and Up split the focused pane on that side with a new terminal in
the same folder, and Alt+Shift+D splits it along its longer side. A plain split runs your default
shell; Alt+Shift+T asks which shell to split with (see
[PowerShell, Windows PowerShell, and Command Prompt](setup.md#powershell-windows-powershell-and-command-prompt)).
A pane too small to split shows a toast instead. Alt+Arrow moves focus to the neighboring pane,
and Ctrl+Alt+Right and Ctrl+Alt+Left to the next and previous one in reading order, wrapping.
Alt+Shift+Arrow moves the focused pane's border, and Ctrl+W closes the pane. Closing a tab's last pane
closes the tab, and closing the window's last pane closes the window. F11 toggles full screen.

In a terminal, Ctrl+C copies the selection, and with nothing selected it goes to the shell as an
interrupt. Ctrl+V pastes text, and with no text on the clipboard it goes to the shell, so Claude
Code can paste an image. Ctrl+Shift+C and Ctrl+Shift+V do the same. Pasted text loses its control
characters other than tabs and line breaks, so text copied from a web page cannot slip in
keystrokes. Shift+Enter sends a newline
without submitting, for multi-line prompts in Claude Code.

Each title strip starts with the kind menu, which turns the pane into another kind in place
(asking first when a scratch pad or Database pane has text or a terminal is running a command
or a coding agent session). Ctrl+Shift+K opens it on the focused pane, so
you can change a pane's kind from the keyboard: type a kind's letter, the same one Launch shows,
or use the arrow keys and Enter. The title strip ends with
collapse, zoom, and close buttons, in that order. The close button closes the pane as Ctrl+W
does. Right-click a title strip for the same actions, plus **Rename**, **Move to new tab** (see
[Tabs](#tabs)) and, on a terminal, **New pin** (see [Pins](#pins)) and **Let agents read and type
here** (see [Naming panes](#naming-panes) and [Pane CLI](#pane-cli)).

Ctrl+Shift+M, or the collapse button on a pane's title strip, collapses a pane into its card; the
terminal keeps running. Click a collapsed card to expand it.

Ctrl+Shift+Z, or the zoom button on a pane's title strip, fills the tab's pane area with the
focused pane, whatever its kind, and the same again restores the layout. The zoom button
appears when the tab has two or more expanded panes, and it pulses while a hidden pane in the
zoomed tab needs attention. Hidden panes keep their state, and terminals release their WebGL
contexts until the zoom ends. Zoom is per tab and is not saved. Splitting, closing, collapsing,
docking, or expanding ends the zoom, and so does Alt+Arrow, which then moves focus as usual.
Ctrl+Alt+Right and Ctrl+Alt+Left keep the zoom: it follows focus to the next or previous pane.
The zoom button on a zoomed pane shows its place among the tab's panes, such as 2/4. Resizing
does nothing while zoomed, and a tab with one pane cannot zoom.

Drag a title strip, a card, or a favorite or recent folder over a pane to dock it: each edge
splits that pane on that side, and the center swaps two terminals (a favorite or recent folder
docks by edges only). A collapsed card dropped on a center takes that pane's place and collapses
it.

To move a pane to another tab without leaving the one you're in, drag its title strip or card onto
that tab's group in the dashboard's Panes section. An expanded pane splits that tab's focused pane
(or lands collapsed when there's no room), and a collapsed one stays collapsed.

Dropping on the 24 px band along an edge of the pane area docks the dragged pane along the whole
edge of the window, taking a third of the space (more when a third would be under the minimum
size). A drop that would leave a pane below the minimum size is refused with a toast. A folder
dropped on a band opens a terminal docked on that edge.

### Naming panes

Double-click a pane's title, or choose **Rename** in its title strip's right-click menu, to give
the pane a name such as `api` or `web`. Enter or clicking away saves it, Escape cancels, and an
empty name brings back the automatic title. A name can be up to 80 characters. It shows in place
of the title on the strip, on the pane's dashboard card, and on a tab named after the pane, and it
is saved with your workspace and your layouts. An agent finds a pane by its name with `bb panes`
and `bb term read`, and `bb scratch --title` names a scratch pad. The **Rename pane** action
(`renamePane`) does the same from the keyboard; it has no default key, so bind it in the
Shortcuts tab to give it one.

### Letting agents read and type into a terminal

An agent in one terminal can read another terminal's output and type into it with `bb term read`
and `bb term send`. A terminal a `bb` command opened is open to agents. Any other terminal is
closed until you tick **Let agents read and type here** in its title strip's right-click menu. The
choice is off for a new terminal and saved with your workspace, and an "agents" marker shows on the
strip while it is on; the item is checked and cannot be cleared on a terminal a `bb` command
opened. Opening a layout never turns it on. An agent can never type into a terminal that runs a
coding agent session, or into the terminal it is running in. Ticking the box lets agents read
everything that terminal has printed, so leave it off for a terminal with secrets in it.

## Relaunch and recovery

On relaunch, Bashboard reopens your tabs and the active tab, with the terminals you had in the same
folders, layout, and collapsed state, and types the agent's resume command into each one that was running a coding agent session:
`claude --resume <session id>` for Claude Code, `codex resume <session id>` for Codex, and
`copilot --resume <session id> --model <model>` for Copilot, which otherwise falls back to its default model.
Turn off **Resume agent sessions** in Settings (`restore.resumeSessions`) to restore terminals without resuming.
A session that was in a permission mode other than the default, such as bypass permissions,
resumes in that mode. The mode saved is the one Claude Code last reported through its hooks, so a
Shift+Tab change made just before closing, with no prompt after it, may not be saved.

Each terminal's scrollback comes back too, above a gray "restored scrollback" line, with the new
prompt below it. It is saved when you close the window and about once a minute while terminals
have new output, so if the app itself crashes you lose at most the last minute or so. Container shells and terminals opened from a layout start empty. Turn
off **Restore terminal scrollback** in Settings (`restore.scrollback`) to stop saving it.

If the window's web view crashes, Bashboard rebuilds the window and reconnects each terminal to
its shell, which kept running, so commands and agent sessions carry on and the screen redraws
with recent output. If the window stops responding for 30 seconds, Bashboard asks whether to
reload it; your shells keep running through the reload. The close button also still closes a
window that stopped responding, after a few seconds. If a saved pane cannot be restored, a
terminal opens in its place and a message says so. On Windows, either event is recorded in `%LOCALAPPDATA%\dev.bashboard\logs\bashboard.log`.

## Scratch pads

A scratch pad is a plain text pane for drafting a prompt or keeping notes beside your terminals.
Ctrl+Shift+S (the `newScratch` action) opens one as a split of the focused pane, and the kind menu
turns any pane into one. A pad's title is its first non-empty line.

A pad saves itself about half a second after you stop typing and comes back with the workspace
on relaunch. Its toolbar has four buttons, then a − and + pair at the right that zooms the text:

- **Send** (Ctrl+Enter, the `send` action) pastes the pad's text into the tab's most recently focused terminal
  without pressing Enter, so you can review it there first. It is disabled in a tab with no
  terminal.
- **Copy** puts all of the text on the clipboard.
- **Clear** empties the pad.
- **Save as** writes the text to a file, and the pad becomes a Files pane showing that file,
  ready to keep editing. Edits from then on save to the file. Esc or the Expand preview button
  brings back the folder's file list.

Ctrl+wheel over the pad zooms it too, and a new pad starts at the zoom you last chose.

Ctrl+W on a pad with text asks first, and closing a tab lists the pads in it that have text.

## Files panes

A Files pane browses a repo's folders and previews the selected file. Ctrl+Shift+E (the
`openFiles` action) opens one at the root of the focused pane's repo (the folder itself when it is
not in a git repo), as a split of the focused pane. When the active tab already has a Files pane
for that repo, Ctrl+Shift+E focuses it instead (expanding it if collapsed). The kind menu on a
title strip lists Files too, and so does the Open menu on dashboard rows (see
[Dashboard](#dashboard)). A Files pane comes back on relaunch in the same folder with the same
file selected, in the same view, and layouts keep it.

The title strip, after the folder's name, has a pin button, Open in File Explorer, Search in this
folder (⌕, which opens a Search pane limited to the folder), and Open terminal here, all for the
current folder, except that in the tree Open in File Explorer opens the selected folder, or the
folder holding the selected file. These buttons, like a terminal's pin button, show only while the pane is focused
or under the pointer. The pin button lists the repo's pinned files and folders, opening the one you
pick in this pane, and its **+ Add** pins the current folder.

The left side is a breadcrumb over the list of the current folder, with folders first and then
files, newest first. The breadcrumb has back and forward buttons (the mouse back and forward
buttons work over the pane too), the path from the repo root (click a segment to go there), a
**Options** button, a sort button, zoom buttons for the list, and a pin button that pins or unpins
the folder (lit while it is pinned). The sort button sorts
files by **Name**, **Type** (extension), or **Modified**; pick the current one again to reverse
it. Folders always stay on top, A to Z (Z to A when you sort by name in reverse). Each Files pane
keeps its own sort, and a new Files pane on a folder starts at the sort you last picked there. Click a row to select and preview it, and press
Enter or double-click to open it: a folder is entered, a file opens in your editor. Ctrl+click
adds or removes a row, Shift+click (or Shift+Up and Down) selects a range, and Ctrl+A selects
every row, as in File Explorer. Up and Down move the selection, Backspace goes up a folder, typing filters the list by name (Backspace edits
the filter, Esc clears it), and the list refreshes when files change on disk. F2 renames the
selected file or folder in place: Enter saves, and Escape or clicking away cancels. Delete sends
the selection to the Recycle Bin (Cmd+Backspace to the Trash on macOS), with no prompt since you
can restore it from there. Ctrl+C and Ctrl+X copy or cut the selection and Ctrl+V pastes into the
folder shown, as in File Explorer, and they work with File Explorer itself: copy there and paste
in a Files pane, or the other way round. Cut rows show dimmed until pasted. On macOS, where
Finder has no Cut, rows cut in a Files pane and pasted in Finder are copied; paste with
Cmd+Option+V there to move them. Pasting a copy into
its own folder names it `name - Copy`, as Explorer does; a name already taken anywhere else is
reported rather than overwritten. The divider between
the list and the preview can be dragged; until a file is selected, the list fills the pane.

Each row shows the file's size and when it was last modified, which a narrow list drops to make
room for the name. The **Options** button opens a menu of **Tree view**, **File size**, and
**Last modified**, each checked while on; uncheck File size or Last modified to hide that detail.
Each pane remembers its choices, and a new Files pane starts with the ones you picked last.

**Tree view** shows the folder as a tree, as code editors do: each folder
row has a chevron, and clicking the row or its chevron, or pressing Enter, expands or collapses
the folder in place. Right expands a folder or steps into an open one, and Left collapses it or steps out to
its parent folder. Sorting applies within each folder, the filter searches every open folder, and
Ctrl+V pastes into the folder of the selected row. The breadcrumb still shows the tree's top
folder: going up, or clicking a segment, starts the tree there. Opening a pinned file or folder
inside the tree expands down to it. Pick **Tree view** again to go back to one folder at a time,
which opens the folder of the selected row. Each pane remembers its view and its open folders,
and a new Files pane starts in the view you picked last (the tree, until you pick). The command palette's **Switch a Files
pane between folder and tree** (the `toggleFilesView` action, which you can bind to a key) does
the same as the menu item.

The preview depends on the file:

- **Markdown** (`.md`) is rendered. Links to other files in the repo open in the pane, `http` and
  `https` links open in your browser, and other links do nothing. Images stored in the repo (a
  relative path such as `assets/screenshot.png`) show inline; images on the web are never loaded,
  and their alt text is shown instead. An Edit toggle switches to the text editor and back.
- **Text and code** open in the text editor, which saves as you type. Text files (`.txt`, or no
  extension) wrap long lines; every other text file (code, JSON, YAML, HTML, and so on) shows line
  numbers and scrolls sideways instead. A file that is not valid UTF-8 (an older encoding such as
  Latin-1) opens read-only, so saving can't mangle its characters.
- **CSV and TSV files** show as a table with the first row as a sticky header. Edit switches to
  the text editor and Done back to the table. Very long files show their first 5000 rows.
- **Images** (PNG, JPEG, GIF, WebP, BMP, ICO, AVIF, and SVG, up to 32 MiB) are fitted to the
  preview, with their size on the toolbar. Click the image, or Actual size, to see it at full
  size and scroll around; click again, or Fit, to fit it back. Transparent areas show a
  checkerboard, and the image updates when the file changes on disk.
- **Binary and large files** (other files over 2 MiB, or text containing NUL bytes) show a notice with the name and
  size, an Open with default app button (the system's app for that file type, such as a PDF
  reader), and an Open in editor button. Programs, scripts, installers, and shortcuts get only
  Open in editor, so a click in the preview never runs them.

**Open in editor**, here and elsewhere, uses the editor chosen in the Editor section of Settings
(see [Settings](settings.md#settings)). Besides the common editors it lists any other editor
installed on the machine, which opens the file without jumping to a line: on Linux, apps whose
desktop entry calls them a text editor or IDE (including Flatpak, Snap, `~/.local/bin`, and
AppImage or tarball installs with a `.desktop` file), and on macOS, apps that declare themselves
editors of plain text or source code. JetBrains IDEs are found whether installed through the
Toolbox App or on their own, and so is the Vim that comes with Git for Windows. Vim and Neovim open
in a new pane beside the focused one, which closes when you quit the editor. If the editor is
missing or will not start, the file opens in its default app and a toast says so.

Runnable files never open in their default app, which would run them. On Windows, scripts,
programs, and shortcuts (`.bat`, `.exe`, `.lnk`, `.ps1`, `.sh`, `.py`, and the like), and any
file whose associated app is a shell or script host, open in Notepad. On macOS,
apps, scripts, installers, and any file marked executable open as text in the default text editor
(TextEdit unless you change it). On Linux, `.desktop` files, AppImages, packages, Windows programs,
and executable files open in the default app for plain text, or not at all when there is none.

Text previews have a Find button (or Ctrl+Shift+F in the Files pane) that searches the file,
ignoring case, and highlights every match. Enter and Shift+Enter step through them, and Esc
closes the bar and selects the current match, so the editor's caret lands on it. The − and +
buttons beside Find zoom the preview, and the pair in the breadcrumb zooms the list; Ctrl+wheel
over either one zooms it as well. A new Files pane starts at the zoom you last chose for each.
In a code file, the **Wrap** button before the zoom buttons wraps long lines instead of scrolling
sideways; plain text always wraps. A new Files pane starts with the Wrap choice you last made.

The preview keeps your place in each file: come back to a file you were reading, from another
file, another tab, or a collapsed pane, and it opens where you left it.

In a code file, Ctrl+G (the `goToLine` action) opens a Line field beside Find: type a line
number, or `line:column` as compilers print it, and the editor scrolls there as you type and
marks the line. Enter or Esc puts you back in the editor with the caret on it. Anywhere else,
including a terminal, Ctrl+G goes to the shell, so Claude Code's own Ctrl+G still works.

**Send** on the preview toolbar points Claude Code at the code you are looking at: select some
lines and click it (or press Ctrl+Enter, the `send` action), and the tab's most recently focused
terminal gets the file and lines without pressing Enter. Claude Code gets them as a mention,
`@src/workspace.ts#L1301-1320`, which attaches just those lines when you send the prompt; other
agents and shells get `src/workspace.ts:1301-1320`. Send a few in a row, then type your question. Shift+click, or Ctrl+Shift+Enter (`sendWithText`),
also sends the lines' text in a fenced block below. With no selection it sends the caret's line.
The path is relative to the terminal's repo. Rendered markdown and CSV tables have no line
numbers, so there Send gives the file alone, and Send with text adds the selected text. Both are
on the editor's right-click menu too. Outside a preview the keys reach the shell as before, and
rebinding `send` changes the scratch pad's Send key as well.

The Expand preview button at the left end of the preview toolbar fills the pane with the
preview and shows the file's name in the toolbar. The same button, or Esc (a second Esc when the find bar is open),
brings the list back. The expanded state is kept on relaunch and in layouts.

The text editor saves about a second after you stop typing, when it loses focus, and on Ctrl+S.
The right end of the preview's toolbar shows where that stands: a dot while an edit waits to be
saved, then a brief "✓ Saved" once it reaches the disk (Ctrl+S shows it too when there is nothing
left to save). If a save fails, "⚠ Not saved" stays there until one succeeds, a toast gives the
reason with a Retry button, and the pane's title turns red; click the indicator to try again.
Edits that could not be saved are never thrown away: Done, moving, and renaming wait until they
are saved, and if you show another file or close the pane, they open in a new scratch pad. A
lock marks a file the editor opened read-only. If the file changes on disk while you have no unsaved edits, it reloads in place. If it changes
while you do (or a save finds it changed), a bar offers Reload, which discards your edits, or Keep
mine, which overwrites the file. Ctrl+Z undoes and Ctrl+Y redoes; Enter starts the next line at
the left edge, with no auto-indent. Tab indents the selected lines, or pads the caret to the next
indent stop, and Shift+Tab unindents. Indents match the file's own: tabs if it indents with tabs,
otherwise its usual number of spaces (two in a file with no indented lines yet). To move focus out
of the editor with the keyboard, press Esc and then Tab.

Code is colored by language, as a code editor does: HTML, CSS (and SCSS, Sass, and Less),
JavaScript and TypeScript (with JSX and TSX), JSON, C#, Python, Markdown, YAML, Rust, SQL, XML,
shell, PowerShell, TOML, and Dockerfiles, including the fenced blocks of rendered markdown and
the source in Edit. The Code colors setting picks the color scheme, or None to turn the colors
off everywhere and show every character in the text color (see
[Settings](settings.md#settings)).

Hover a row for its menu: **Open terminal here**, **Open in File Explorer**, and **Search in this folder** (folders), **Open in editor**, **Open in Local Browser** (an `.html` or `.htm` file, on Windows), **Open in Database** (a SQLite file), **Cut**, **Copy**, **Paste** (a folder, into it), **Copy path**,
**Insert path** (pastes the path relative to the Files pane's root, or the absolute path outside
it, quoted for the shell of the tab's most recently focused terminal, without pressing Enter),
**Move to** (files; the repo's pinned
folders and the current folder's subfolders), **Rename**, **Pin**, and **Delete**. With several rows selected, the menu
offers Cut, Copy, Copy paths, Insert paths, Move to, and Delete for all of them. A right-click on
empty space below the rows, or on the breadcrumb, offers **Paste** into the current folder. Every
right-click menu in the list and on the breadcrumb ends with **Tree view**, checked while the tree
shows, which switches views as the **Options** menu does.

Drag files onto a folder row to move them there, for example a finished plan into `done/`. A
breadcrumb segment takes them too (to move them back up), and so does another Files pane's list,
for the folder it shows. The folder highlights and the drag reads "Move to <folder>"; a drag that
includes a folder only inserts paths.

### Dragging paths onto terminals

Drag files from File Explorer, or rows from a Files pane, a Search pane (match rows, file headers,
and file name rows), or a Git pane (Staged and Changes), onto an expanded terminal, a scratch
pad, or (a SQLite file only) a Database pane. A terminal highlights while a path is over it; dropping pastes the paths without pressing
Enter and focuses the terminal, and a scratch pad takes them at its caret. Paths inside the
terminal's repo are relative, others are absolute, and paths with spaces or special characters are
quoted for the shell. A name holding a control character goes in only to bash, zsh, or ksh. Holding a drag over a tab for half a second switches to it.

### Pins

Pins are the files, folders, and commands you keep close in a repo, or in any folder outside one.
Pin the current folder from the breadcrumb or the **+ Add** of the Files pane's title strip pin
button, or any row from its menu; they appear in the dashboard's **Pins** section (the heading
collapses them, and the dashboard's right-click menu or the Pins toggle in Settings hides it), where a click
opens one (a folder in a Files pane, a file in its folder with the file selected), its rename
button renames it, a handle drags it to reorder, and its remove button removes it. A pin whose file or folder is gone is
dimmed and does nothing.

A **command pin** keeps a command you run often, such as
`dotnet run --project src/Project.Name.Api`, with a name and the folder it runs in. Add one with
the **+** at the right of the Pins heading, **+ Add** in the menu of the pin button at the right
of a terminal's title strip, or New pin in the title strip's right-click menu; each opens a popup
with Name and Command fields, in the focused pane's or that terminal's folder (the title strip's
ways fill Command with any selected text). The pin button's menu also lists the repo's command
pins, then below a line the global ones, so you can run one in that terminal's folder without opening the
dashboard. Alt+Shift+P (Cmd+Option+P on macOS) opens that menu on the focused terminal, or the
Files pane's pin menu on a focused Files pane.
Clicking the pin types the command into the focused terminal when it is idle and in that folder,
or into a new terminal opened there, without pressing Enter, so you choose when to run it. A new
terminal uses the focused terminal's shell, or your default shell when no terminal has focus. The
row shows a running mark while the terminal it last typed into is busy. Its pencil button, F2,
or Edit in its menu changes the name and command; the folder stays as it was pinned.

The popup's **Scope** chooses where the pin lists: **This repo** (**This folder** outside a git
repo), the default, or **Everywhere**. A global pin lists in the Pins section for every folder, after
the repo's own pins with a globe icon, and runs in the focused pane's folder, so it suits commands
like `git fetch --prune` or `pnpm install`. Changing Scope when you edit a pin moves it between the
two lists. The globe at the right of the Pins heading hides global pins from the section, which
keeps a long list out of the way; while they are hidden, a pin button in the dashboard's top bar
drops a menu of them, sorted by name. While the whole Pins section is hidden, that button lists
the focused repo's pins first, then the global ones, with **+ Add** for a new command pin. The
command palette lists them too.

Pins are kept in `repos.json`, and global pins in `pins.json`, next to `settings.json` (see
[Settings](settings.md#settings)); both are plain JSON you can edit by hand, and the panel updates
when you save them.

## Git pane

A Git pane shows a repo's status and lets you stage, commit, undo the last commit, and manage
branches without leaving Bashboard. Ctrl+Shift+G (the `openGit` action) opens one at the root of the focused pane's
repo, as a split of the focused pane. When the active tab already has a Git pane for that repo,
Ctrl+Shift+G focuses it instead (expanding it if collapsed). In a folder outside a repo,
Ctrl+Shift+G shows a toast and opens nothing. The kind menu on a title strip lists Git too, and so
do Launch and the Open menu on dashboard rows, which offer Git only for a git repo (see
[Dashboard](#dashboard)). A Git pane comes back on relaunch on the same repo and tab, and layouts
keep it.

Across the top, the branch line sits beside the **Changes** and **Branches** tabs. In Changes, the
commit box, file lists, and recent commits stack on the left, and the diff for the selected file
or commit sits on the right:

- **Branch line** shows the branch, its upstream, and how many commits it is ahead and behind. A
  detached HEAD is shown as such. It also holds a last fetch label ("Fetched 3 min ago", or "Fetch
  failed" with git's output as its tooltip) and the **Fetch**, **Pull**, and **Push** buttons.
  Fetch runs `git fetch --prune`. Pull shows how many commits you are behind and runs
  `git pull --ff-only`, so it never merges. Push sends your commits; on a branch with no upstream
  it reads **Publish** and pushes to `origin` (or the repo's only remote) and sets the upstream.
  Publish is disabled, with a tooltip, in a repo with no remote or with several and none named
  `origin`. The three buttons are disabled while one runs, and a failure shows git's output under
  the commit box. Click the branch name for the **branch switcher**: type to filter, Up and Down
  to move, Enter to switch. Remote branches are listed after local ones, and picking one checks it
  out. When what you typed is a new valid name, the last row creates that branch from HEAD and
  switches to it.
- **Size badge.** When the branch has grown past `git.branchSizeThreshold` (400 lines by default;
  see [Settings](settings.md#settings)), an amber chip after the branch name shows the line count,
  such as "512 lines". It counts the lines changed since the branch left its comparison ref
  (the Branches tab's "Compare with" choice), committed or not and untracked files included, and
  leaves out tests, lockfiles, and generated files such as EF Core's model snapshot, a Prisma
  `generated/` folder, drizzle-kit's `meta/*_snapshot.json`, and anything `.gitattributes` marks
  `linguist-generated`, `linguist-vendored`, or `-diff`; hover it for the added and removed lines, the file count, and
  what was left out. It disappears when the branch is back under the limit, and a threshold of 0
  turns it off. Session cards in the dashboard show the same chip on a terminal in an oversized
  branch.
- **Commit box** takes a multi-line message. Commit is enabled when something is staged and the
  message is not blank. Ctrl+Enter in the box also commits. Commit runs the repo's hooks as usual,
  so a failing `pre-commit` hook stops the commit: its output shows under the box and your message
  stays in it.
- **Staged** and **Changes** list the files. Changes holds unstaged, untracked, and conflicted
  files, each with its status letter. Hover a row for **Stage** or **Unstage** and **Open**,
  which shows the file in the tab's Files pane for the repo (opening one if there is none) so you
  can edit it there; right-click a row for the same, as **Show in Files**. Right-click a row in
  Changes for **Revert changes**, which asks first, then throws away the file's unstaged changes
  (keeping anything staged) or, for an untracked file, deletes it. The button in a list's header stages or unstages every row in it. A rename shows as
  `old -> new`.
- **Recent commits** lists the last 20 commits with subject, short hash, and relative time. A commit
  that no remote-tracking branch contains is marked unpushed. Right-click an unpushed commit to
  push it: **Push** on the newest commit pushes the branch, and **Push up to here** on an older
  one pushes that commit and the ones before it, keeping newer commits local. Both need the branch
  to have an upstream; use the branch row's Publish first otherwise. `bb git log <path>` narrows
  the list to one file's history, renames followed, and a chip beside the heading names the file;
  click the chip to bring back the full log (see [Pane CLI](#pane-cli)). `bb git show <hash>`
  selects a commit and shows its diff, reading further back when it is not among the last 20.

Click a file row to see its diff: the unstaged change for a row in Changes, or the staged change for
a row in Staged. An untracked file shows its whole content as added. Click a commit to see its
changes. A diff over 1 MiB is cut off with a note that it was truncated. The − and + buttons above
the diff, or Ctrl+wheel over it, zoom it, and a new Git pane starts at the zoom you last chose.
The **Wrap** button before them wraps long diff lines, and a new Git pane starts with your last choice.
The divider between the lists and the diff can be dragged; until a file or commit is selected, the
lists fill the pane. Code in the diff is colored by the file's
language, under the green and red of added and removed lines, unless the Code colors setting is None.

Push never forces. A rejected push shows git's message, and after undoing a pushed commit the
force push stays in a terminal.

Bashboard fetches in the background for every repo with an open Git pane, every
`git.autoFetchMinutes` (5 by default; see [Settings](settings.md#settings)), so the behind count and the
label stay current. It pauses while the window is minimized or hidden and catches up when you come
back. A background fetch never prompts for credentials, and after three failures in a row it stops
for that repo until you press Fetch; a manual Fetch, Pull, or Push may show Git Credential
Manager's sign-in window.

**Undo commit** appears above the diff when you select the newest commit, and only while it is HEAD. The confirm
names the commit, and warns when it is already pushed: undoing it rewrites history the remote
has, so you'll need to force push afterward. Afterward the commit's changes are staged again and its
message goes back into the commit box, ready to edit and commit again. The undo is refused, and the
reason shows beside the button, when HEAD has moved since the pane loaded, the commit has no
parent, or a merge, rebase, cherry-pick, or revert is in
progress.

### Branches tab

The Branches tab lists your local branches, the current one first and the rest newest first, and
under them a collapsed **Remote** section of remote branches you have no local copy of. Each row
shows the branch's last commit and how far it is ahead (↑) or behind (↓) its upstream. A **gone**
badge means its remote branch was deleted, usually because its pull request was merged. A
**worktree** badge means another worktree has it checked out; git won't switch to or delete such a
branch, so its row offers **Open**, which opens a Git pane on that worktree.

When the repo has more than one worktree, a **Worktrees** group sits above the branches. Each row
shows the worktree's folder, its branch (or commit, when detached), how far it is ahead of and
behind the primary branch, and a badge: **Merged**, **Probably merged** (its remote branch was
deleted), **Locked**, or **Prunable** (its folder is gone). Click a row, or press Enter, to see its
last commit, its upstream, and whether its working tree is clean. Its **Open** menu opens the
worktree as a Terminal, Files, Git, or Search pane, or in your editor, and **Delete** (or the
Delete key) removes it after a confirm, offering to delete a merged branch too. Delete refuses
while any pane or Claude session is working in the folder, and never deletes a worktree with
uncommitted changes. The **Compare with** button in the group's header picks the primary branch;
Automatic uses the remote's default branch, or else the first of `dev`, `develop`, `main`, and
`master` that exists. The choice is saved in `repos.json`. To create a worktree, see
[New worktree](#new-worktree).

- **Filter or create.** Typing in the field at the top filters both lists (and opens Remote).
  Press Enter, or New branch, to create a branch with that name and switch to it. It starts with
  no upstream, so Push reads Publish. Right-click a branch and choose **New branch from here** to
  base the new branch on it; the chip beside the field shows the base, and clicking it goes back
  to HEAD.
- **Switch** (or double-click, or Enter). With uncommitted changes that the switch would
  overwrite, git refuses and its message shows above the list. Bashboard never stashes for you.
- **Rename** (or F2) edits the name in place; Enter saves and Escape cancels. A branch with an
  upstream loses it on rename, since the upstream would still point at the old name, and Push reads
  Publish.
- **Delete** (or the Delete key) removes a merged branch straight away. For an unmerged one, a
  confirm says how many commits are on no other branch before you choose Delete anyway.
- **Clean up N gone** deletes every gone branch at once, after a confirm that lists them. A
  squash-merged branch looks unmerged to git, so these are deleted even when unmerged.
- **Check out** on a remote branch creates a local branch that tracks it and switches to it.

After a delete or clean-up, a toast offers **Restore** for a few seconds, putting the branches back
where they were. A right-click on a row also offers Copy name and Insert name, which types the name
into the tab's most recent terminal, quoted for its shell when it holds special characters.

The pane refreshes when git changes the repo, when its window regains focus, and when it comes back
on screen; a pane in a background tab or a collapsed pane waits until it is shown again. A pane
whose folder is outside a repo or missing shows a notice in place of its body.

Bashboard runs `git status` and `git diff` on its own in the repos your panes sit in, for the Git
pane, the dashboard, and the branch size meter. Those runs never start a program a repo's own git
config names: `core.fsmonitor` is off, commit signatures are not checked, diffs skip external diff and textconv drivers, and filter
drivers the repo defines in `.git/config` are skipped on reads (drivers in your global config, such
as Git LFS, still run). Diffs of binary files that a textconv driver would turn into text show as
binary. Fetch, pull, push, commit, and the other actions you take in a Git pane run with the
repo's full config, hooks included, as `git` in a terminal does, so only take them on repos you
trust.

### New worktree

`bb worktree new <branch>` (see [Pane CLI](#pane-cli)) and the command palette's **New
worktree...** create a worktree for a task and open a terminal in it. The palette entry asks for
the branch, shows what it will branch from before you confirm, and has optional Agent and Prompt
fields.

- **Fetch first.** Bashboard fetches the remote before branching, so the branch starts from current
  remote state. The remote is the one your comparison ref uses, else your branch's upstream, else
  `origin`. If the fetch fails (offline, no remote), a warning shows and the worktree is created
  from your local refs.
- **Base.** The new branch starts at the repo's comparison ref, the same one **Compare with**
  picks in the Worktrees group, and the plan line names it with its short commit, such as
  "Branching feat/login from origin/main (a1b2c3d)". `bb worktree new <branch> --from <ref>`
  starts from another ref, and `--from HEAD` starts from the commit the folder you ran it in is
  on. The branch has no upstream, so Push reads Publish.
- **Location.** The worktree is a sibling of the main worktree's folder, named `<repo>-<branch>`
  with `/` and other characters Windows rejects in a file name replaced by `-`. The command fails
  if the branch or the folder already exists.
- **Copying local files.** A `.worktreeinclude` file at the main worktree's root lists gitignored
  files to copy into each new worktree, such as `.env` or a `node_modules` folder, one path per
  line, relative to the root:

  ```
  # copied into every new worktree
  .env
  node_modules
  ```

  Only literal paths work. A glob, a line starting with `!`, an absolute path, or a path with `..`
  is skipped with a warning, as is a path that does not exist, is tracked by git, or is not
  gitignored. Files and folders are copied, not linked; a symlink inside a copied folder is
  skipped. A path the new worktree's checkout already holds is left as checked out, and a path
  that runs through a symlink in the new worktree is skipped, so a copy never lands outside it.
- **Setup script.** If the repo has a `.bashboard/setup.sh` (commit it so everyone gets it), it
  runs in the new terminal, visible, under bash. On Windows the pane opens with the Git Bash
  profile for this, whatever your default profile is. The script runs from the new worktree's
  folder, with these environment variables:

  | Variable | Value |
  | --- | --- |
  | `BB_ROOT_PATH` | The main worktree's folder |
  | `BB_WORKTREE_PATH` | The new worktree's folder |
  | `BB_WORKTREE_NAME` | The new folder's name |
  | `BB_WORKTREE_INDEX` | A small number, 1 for the first worktree, unique among the repo's worktrees; a deleted worktree's number is reused |

  `BB_WORKTREE_INDEX` lets each worktree take its own ports, so several can run side by side. This
  setup script gives each worktree its own Postgres port:

  ```sh
  #!/usr/bin/env bash
  cp "$BB_ROOT_PATH/.env.example" .env
  echo "POSTGRES_PORT=$((5432 + BB_WORKTREE_INDEX))" >> .env
  pnpm install
  ```
- **Approval.** The first time a repo's setup script would run, Bashboard asks, with a **Show
  script** button to read it first. Approving remembers that exact script for the repo in
  Bashboard's own settings folder (`worktree-trust.json`), not in the repo. If the script changes,
  even by a character, Bashboard asks again. Declining opens the terminal without running setup,
  and without starting the agent. A script that is not UTF-8 text cannot be approved.
- **Agent.** With an agent (Claude Code, Codex, or Copilot) and a prompt, the agent starts in the
  pane after setup finishes, with the prompt as its first message. If setup fails, the agent does
  not start.

## Ship pane

A Ship pane shows how your repos' CI and pull requests are doing, from their code hosts, so you
can watch a build or see what awaits review without leaving Bashboard. It opens on an
[Overview](#overview) of the repos you have pinned, and a click on one shows that repo's own CI runs
and open pull requests. It supports GitHub (github.com and GitHub Enterprise Server), GitLab
(gitlab.com and self-managed hosts), Bitbucket Cloud, and Azure DevOps Services. The command palette's Open the Ship tab, the Ship section's button on the dashboard, and
**Ship** in the kind menu of a pane with no folder show the Overview. Click Ship in Launch, or
choose **Ship** in the kind menu of a pane with a folder, and the pane opens on the repo of that
folder, found from the repo's remote. A Ship pane comes back on relaunch where you left it, and
layouts keep it. Its title is the repo's name while it shows a repo, and "Ship" on the Overview.
In a folder outside a repo, or in a repo with no remote, it shows a notice.

It reads the host with a sign-in you already have: the GitHub CLI (`gh`) for GitHub, the GitLab CLI
(`glab`) for GitLab, a Bitbucket API token you add once in the dialog's
[Accounts tab](#help-settings-and-shortcuts) (or with `bb auth bitbucket` in a terminal), and for
Azure DevOps a personal access token for each organization, added the same way (or with
`bb auth azure-devops <org>`), or else the Azure CLI. When one is missing, the pane says so and its buttons do the
next step (install, sign in, add a token, open the token page, copy the scopes, or manage accounts),
with the notice in place of the list it could not fill. Install and sign-in commands run in a
terminal split off the pane, in the repo folder; the split closes when the command exits cleanly, and one still open when
you quit comes back as a plain shell. When you return to the window after fixing the problem, the
pane looks again on its own, unless the error is a rate limit. The full steps are in
[Code hosts](setup.md#code-hosts).

### Overview

The Overview has one row per pinned repo, across GitHub, GitLab, Bitbucket, and Azure DevOps,
ordered by what needs you first. A row shows the repo's `owner/name` with a GH, GL, BB, or AZ badge, led by an icon for its newest pipeline run on any branch (a green check, a red X, or a spinner while running), a summary of its open pull
requests ("3 PRs open, 1 draft, 1 needs you, 1 approved", highlighted while a review is waiting on you, or in green while one of your own is approved and ready to merge, with who approved it in the tooltip), the number of
pipelines queued or running on any branch ("2 pipelines running", shown only while some are), and a status icon
for each of its **health branches**: the repo's default branch, the branches its open pull requests
target (usually the deploy branches), and any you list for the pin. Each shows how its newest run
ended and how long ago, or "No recent run" when none of the repo's latest 20 runs was on it. When a
repo cannot be read, its row says why, beside the last good data, with a button for a sign-in or
install command where one applies, or one that opens the Accounts tab (**Manage accounts**, **Add
token**, or **Replace token**).

Rows are ordered by the first of these that applies: a health branch whose latest run failed, a pull
request awaiting your review, your own pull request with changes requested or failing checks or
approved and ready to merge, a health branch that is running, and then the rest by most recent activity. Rows tied on one of the
first four keep the order of your pins.

Click a row or its running count to see its Pipelines, or its pull request summary to see its Pull requests. Right-click
a row for **Open Pipelines**, **Open Pull requests**, **Open in browser**, **Open terminal here**
(when the pin has a local clone), **Copy link**, and **Unpin from Overview**; when the pane is wide enough, the same actions
(except Unpin) are buttons at the right of each row. In a repo's own view,
the **Overview** link at the start of the tabs goes back. A repo you pinned without a local clone
has no checked-out branch, so its This branch checkbox is disabled and it has no account button; it
uses the host's default account.

The Overview shows when it was last updated and has an **Add** button (see Pinning), its own **Accounts** button, which opens the
Accounts tab, and a **Refresh** button. It refreshes by itself while the window is visible and the
Overview or the dashboard's Ship section is on screen or the Needs you list is on, more often while
a run is going. Bitbucket is polled more slowly, and the bar shows its pace, such as "Bitbucket every 3
min". `ship.overviewRefreshMinutes` sets the interval (see [Settings](settings.md#settings)).

**Pinning.** A repo's own view has a **Pin to Overview** button (**Unpin** while it is
pinned). The Overview's add box pins a repo without opening it. With nothing pinned it shows
under the empty note; once a repo is pinned it is tucked behind the **Add** button in the bar,
left of **Accounts**, and opens under the bar until you click **Add** again or press Escape. Its
**?** button explains the forms with examples: type `owner/name` (github.com, or
bitbucket.org when every pin is on Bitbucket), `host/owner/name`, or paste a link, which can be an
https or ssh remote URL or the address of a page in the repo, and press Enter or **Pin to
Overview**. Below the box, the folders in your repos list and favorites that are on a host the Ship
pane supports are offered as one-click pins, and pinning one records the folder as the repo's local
clone. Pins are saved as `ship.pinnedRepos` in `settings.json`, where you can also list extra
`branches` for the health row (see [Settings](settings.md#settings)).

**Dashboard.** The dashboard's Ship section, after Ports, has one line for the pipelines running (the
run itself when there is just one, else a count) and another counting the open pull requests that
aren't drafts. Hover a count to list the runs or pull requests behind it. What the pinned repos need from you (a health branch that failed, your own pull
request with changes requested or failing checks, your own pull request that is approved and ready
to merge, pull requests awaiting your review, and a pinned repo that needs a sign-in) is in the
[Needs you](#dashboard) list instead. With no repo pinned yet, the Ship section shows a Pin repos
row that opens the Overview. The setup wizard's Favorites
step can pin repos too: tick "Also pin them to the Ship Overview" before adding, an option shown
when some listed repo is on a host the Ship pane supports. Click a line to open that
repo's Pipelines (when the line is about one repo) or the Overview (for a count across repos); the
button in the section's header opens the Overview. Turn the
section off with `dashboard.sections.ship`.

### A repo's view

Across the top, the bar holds the **Overview** link, the **Pipelines** and **Pull requests** tabs,
a **This branch** checkbox, which names the branch you have checked out, an **Open** checkbox (on
the Pull requests tab only), the repo's `owner/name`, which opens it on the host when clicked, the
account button, **Pin to Overview**, **Accounts** (which opens the Accounts tab on this repo's
host), and **Refresh**. This branch is clear by default; check it on Pipelines to list only runs
on your branch, or on Pull requests to list only pull requests from it. Each tab remembers its own
setting, so you can scope runs to your branch and still browse every pull request. Open is
checked by default, listing only open pull requests; clear it to list the latest ones in every
state, with merged and closed ones marked. The pane remembers these choices across restarts.

- **Pipelines** lists the latest 20 runs, newest first: a status icon, the commit message or run
  title, the workflow or pipeline name, number, branch, and who started it, then how long ago and
  how long it took, which redraw every second. Click a run to expand its jobs, each with its duration and, on GitHub and Azure DevOps, its steps
  with failed ones marked (an Azure DevOps job's steps are its tasks, and a job in a named stage
  starts with the stage's name; a GitLab job has no step list). **Show log** loads a job's log (the last 1 MiB of it). When Bashboard can find the first
  real error in it (a `##[error]` or `error:` line, a `TypeError:` or `panic:`, a failed test,
  and the like, skipping the "exit code 1" summary at the end), the log opens with that line marked
  and two lines of context above it, and **Jump to end** scrolls to the last line; otherwise it
  opens at the end. The buttons at the right of each run open it in the browser,
  **Re-run** it, **Re-run failed** jobs (GitHub, GitLab, and Azure DevOps), **Cancel** it, or **Copy link**; one that
  does not apply to the run right now is grayed out. Right-click a run for the same actions, and for
  **Fix with agent** on a failed run (see below).
  In a narrow pane the buttons are hidden and the right-click menu has them all. Cancel asks first, with a
  button that reads "Cancel workflow run", "Cancel pipeline", or "Cancel build"; Re-run does not ask. A Bitbucket
  pipeline's jobs are its steps and have no per-command list. On Azure DevOps, Re-run failed re-runs
  the build's failed stages and there is no plain Re-run. On GitLab, Re-run and Re-run failed both
  retry the pipeline's failed jobs. Re-run and Cancel need a token with write scopes on Bitbucket,
  GitLab, and Azure DevOps; see the scope tables under [Code hosts](setup.md#code-hosts).
- **Pull requests** lists pull requests in groups: **Review requested** (you are a requested
  reviewer who has not reviewed), **Yours**, and **Others**, each row with its author, branches,
  review state, checks, and last update. Click one to open it in the browser, or right-click to
  copy its link or branch name. The list holds the 50 most recently updated, and a note below the
  groups, such as "Showing the latest 50 of 60 open pull requests.", says when the repo has more. GitLab calls them merge requests,
  and a merge request's approvals and pipeline status appear one poll after the list does. On Azure
  DevOps, a reviewer's Approved or Approved with suggestions vote reads as approved, and Waiting for
  the author or Rejected as changes requested.

**Fix with agent.** Right-click a failed run in a pane showing a repo on your machine and choose
**Fix with agent** (on any host that serves job logs).
Bashboard gathers up to five failed jobs, each with its failed steps, its link, and up to 150
lines of its log starting just above the first error, and types that into a coding agent
terminal in the repo's folder, without pressing Enter, so you can read it, edit it, and send
it. It picks the terminal you used most recently in that folder whose agent is idle or done, never
one in the middle of a turn. With none, it opens a `claude` terminal next to the pane, waits for
the agent to report in (hooks need to be installed, see [Claude Code hooks](setup.md#claude-code-hooks);
without them it waits 20 seconds), and then types the prompt. Containers' logs have the same
button (see [Containers](#containers)).

A finished run raises a toast, such as "Workflow run passed: CI on main", whose **Open** action
opens the run. Several Ship panes on one repo share their requests and each finished run toasts
once. A pane showing a repo polls only while it is expanded and the window is visible, faster while
a run is queued or running, and its pull requests only while their tab is showing. Bitbucket and
Azure DevOps are polled more slowly.

**Accounts.** When you are signed in to several GitHub accounts on one host, the bar shows
"as @name". Click it to pick the account this repo uses, to sign in another one, or to open
**Manage accounts**, which is the dialog's Accounts tab (the **Accounts** button in the bar opens
it too, whatever the account count). Picking sets the
repo's `credential.username`, which Git Credential Manager also uses for push and pull, so the pane
and your pushes agree. When the repo has no account of its own, the button is shown in a warning
color: the pane is following whichever account `gh auth switch` last chose.

A host Bashboard does not recognize shows a notice; for a self-hosted GitHub Enterprise Server host
that `gh` is not signed in to, add it to `ship.hosts` (see [Settings](settings.md#settings)).
A self-managed GitLab host is recognized when GitLab CLI's config lists it or `ship.hosts` names it.
Azure DevOps Server is not served; only Azure DevOps Services (dev.azure.com) is.

### Runs on a terminal's branch

When a new CI run appears on the branch a terminal is on, usually right after a push from that
terminal, the run attaches to the terminal. Its card in the dashboard shows a chip on the model
line with the run's name, number, and status (`build #42 running`, `passed`, or `failed`), and
hovering shows the name and link. If several terminals share the worktree and branch, the one you
focused most recently gets it. The run stays on the card until a newer one starts or the terminal
moves to another branch. When it finishes while you are not looking at the terminal, a pass marks
it `done` and a failure marks it `failed` (canceled and skipped runs mark nothing), which show on the title strip, card, and tab and join
Ctrl+Shift+N, as in [Attention and status](#attention-and-status). Bashboard only watches: it never
types into the terminal or re-runs anything, and it shows nothing when no code host account is
signed in.

## Code search

A Search pane searches the files of a repo for a text or regex query and lists the matching lines.
Ctrl+Shift+H (the `openSearch` action) opens one for the focused pane's repo, as a split of the
focused pane. Outside a repo, it searches the folder itself. Launch's Search button, the
Open menu on dashboard rows, and the kind menu on a title strip open one the same way. Each of them
always adds another Search pane, even when the tab already has one. When the focused terminal has a
selection that is a single line, that text becomes the starting query.

The top bar has a query field, three toggles (**Match case**, **Whole word**, and **Regex**), and
**Files to include**. Without Regex, the query is literal. Files to include takes comma-separated
globs, such as `*.ts, src/**`; a glob with no slash matches a file name at any depth, as in a
`.gitignore`. Includes apply after the ignore rules below, so a glob cannot bring back a file that
is skipped.

The search walks the folder and honors `.gitignore` and `.ignore` files and git's global excludes,
inside a repo or not. Hidden files and folders are skipped, including `.git`. Files over 2 MiB and
files containing a NUL byte are skipped.

Results list file names that match first, under **File names**. Below them, each file with matching
lines gets a collapsible group showing its relative path and match count, and each matching line
shows its line number with the hits highlighted. The footer counts the results and files. The list
stops at the first 5,000 matching lines, and the footer says so; narrow the search to see the rest.

A search starts 250 ms after you stop typing in the query field or changing a toggle or include
glob, and Enter runs it at once. A new search cancels the previous one, so the list only ever shows
the latest query. An invalid regex or include glob shows its message under the fields.

Up and Down move through the file names and matching lines, and the preview on the right shows the
selected file scrolled to its line, which is highlighted. The preview is the same text editor as
the Files pane's, with line numbers, so you can fix a match in place: it
saves as you type, and once you leave the preview after a save the search runs again, so the list
follows your edit. Esc in the preview goes back to the list, Find (or Ctrl+Shift+F in the
preview) searches the file, and Ctrl+G goes to a line. The divider between the list and the preview can be dragged; until a result
is selected, the list fills the pane.

Code in the preview is colored, as in a Files pane. A markdown file opens rendered, with **Raw** and **Preview** buttons after the zoom buttons. Switch
to Raw to see its source with line numbers and edit it; the pane remembers the choice for the next
markdown file you select. Links in the rendered file open their target in the preview.

A hovered or selected row shows two buttons: 🗀, **Show in Files**, shows the file in
the tab's Files pane for the repo (opening one if there is none), and ↗, **Open in editor**, opens it
in your preferred editor at the line. Enter and a double click on a matching line also open it in
your editor. A file's group header has the same two buttons, which act on the file with no line.
Right-click a row for the same two items plus Copy path and Insert path; a matching line's menu
also has Send reference and Send with text, which send its file and line to the tab's terminal,
as the preview's Send does (see [Files panes](#files-panes)). Ctrl+Enter and Ctrl+Shift+Enter on
the results list do the same for the selected line, and in the preview they send its selection. A file the preview cannot
show, because it is binary or over 2 MiB, shows the same notice as the Files pane, with Open with
default app and Open in editor buttons. The − and +
buttons above the preview, or Ctrl+wheel over it, zoom its text, and a new Search pane starts at
the zoom you last chose. The **Wrap** button before them wraps long lines, and a new Search pane
starts with your last choice.

The pane's query and options are saved with the layout. A Search pane comes back on relaunch with
its query and options, and a non-empty query runs again as soon as the pane loads.

## Dashboard

The panel opens on the right (or the left, with `dashboard.side`) on start (set
`dashboard.visibleOnStart` to `false` to start without it), and Ctrl+Shift+D toggles it. Its top
bar holds the **⚙** (Settings, also Ctrl+,) and **?** (Help, also F1) buttons, which open the
[app dialog](#help-settings-and-shortcuts) on those tabs, and the × at its right end hides the
panel, the first time with a notice naming the ways back. While it is hidden, a small handle sits
on that edge of the window, halfway down; click it to bring the panel back.

F6 moves focus into the panel (showing it for the moment if it is hidden). There the arrow keys
move between rows, Enter clicks the focused row, Left and Right collapse and expand sections, Tab
reaches a row's buttons, F2 renames the focused favorite, layout, pin, or tab group header, and F6
or Escape returns to the pane.

Drag the panel's inner edge to make it wider or narrower; the width is saved with the workspace.
Past 600 px the panel splits into two columns, each with its own top slot and list, each scrolling
on its own (a column's scrollbar appears while the pointer or focus is in it); narrower than that,
the two stack back into one. The first split puts the clock, Wave, Media, System, Local AI models,
Containers, and Ports on the right, and the rest on the left.

**Panes** has a card for every pane in the order they were opened. With two or more tabs, the
cards are grouped under a header for each tab showing its name, pane count, and status; click a
header to switch to that tab, or right-click it to rename the tab. A terminal's card shows its
status (a green check mark when it is done), folder, and time since its status last changed. While
a coding agent session runs in it, a line below the folder shows the model and the tokens in its
context, as "Opus 5.5 · 112k / 200k" for Claude Code and "Codex · gpt-5.5 · 112k / 272k" for the
others, which lead with the agent's name. When the context window is known, a small bar after the
count shows how full it is, turning amber at 80% and red at 90%; Claude Code's window comes from
its status line, so it appears once the status line has drawn with the Claude hooks installed (see
[Usage limits and your status line](setup.md#usage-limits-and-your-status-line)). A terminal in a
branch over the size limit also gets an amber chip with its line count on that line (see the
[size badge](#git-pane)). A card for any other kind of pane shows the kind's icon and the pane's
title.

Folder paths under the card titles are hidden by default; the **↳** button on the Panes header
shows them, and the choice is saved with the workspace. While they're hidden, hover a card's title
to see its full path. The sparkle button beside it shows only the terminals running a coding agent
(Claude Code, Codex, or Copilot), and that choice is saved too. Each tab's header still counts all
its panes, so a tab with no agent shows just its header; with a single tab, the other panes fold
into one "(2 other panes)" row instead. Click a card to focus its pane (for a pane hidden by a
zoom, that brings it back and ends the zoom in its tab), or use its close button, which asks first
when a Claude session is running there or a scratch pad has text.

Click a section's header to collapse or expand it; the choice is remembered across launches. Drag
a section's header, or the clock, to put the sections in a different order, in the top slot above
Pins or the list at the bottom, in either column; that is remembered too. Dragged while the panel
shows one column, a section joins the column of the section just above where you drop it. With two
columns, drag the Pins header to move Pins to the other column; they always sit at the end of that
column's top slot. Right-click an empty spot or a section header for a menu that shows or hides
each section, or use Settings (see [Settings](settings.md#settings)).

**External sessions** lists Claude Code sessions running outside Bashboard, such as in another
terminal app or VS Code; click one to see its folder and session id with copy buttons. The section
appears only while there are some.

Hover any card or session for a folder button that opens its folder in File Explorer, and an Open
menu beside it that opens the row's repo root as a Terminal, as Files (see
[Files panes](#files-panes)), as Git (see [Git pane](#git-pane), for a git repo only), as Search
(see [Code search](#code-search)), or in your Editor. Favorites and recent folders show the same
Open menu, which also lists File Explorer, and a favorite shows a ✎ to rename it.

**Launch** sits at the top by default and appears while the focused pane is in a folder (a
scratch pad keeps the last one shown). Its row of icons opens a Terminal, Files, Git, Scratch, Search (see
[Code search](#code-search)), or Ship (see [Ship pane](#ship-pane)) pane at the
focused pane's repo root, with Git and Ship for a git repo only (Ship opens on that repo, not the
Overview); hover one for its name and shortcut. While you hover, the
panes show where the new one will open: the focused pane outlined and the new pane's share of it
highlighted, or the Files or Git pane it would bring forward, or a note that it opens collapsed
when there is no room. Like the other sections it can be dragged elsewhere or turned off; it does
not collapse.

Ctrl+Shift+L (the `openLaunch` action) opens the same choices, plus Containers, Database, and Ports, as a
menu over the focused pane, outlined in your accent color with the rest of the window dimmed:
press a letter (**t** Terminal, **g** Git, **f** Files, **o** Ship, **s** Search, **c**
Containers, **d** Database, **r** Ports, **b** Local Browser, **p** Scratch), or use the arrows and Enter, with the same preview as you
move. Containers appears once Docker or Podman is installed. While Launch is turned
off, a **+** button at the far left of the top bar drops this menu. Ctrl+Shift+X (the `openEditor`
action) opens the focused pane's repo in your editor directly, or its folder outside a repo.

**Needs you** sits just under Launch and holds everything you should act on, so you don't scan the
other sections for it. It has no headings, but it keeps three groups in order, oldest first within
each. First come terminals waiting for you, whose rows breathe in the accent color like their
cards in Panes; any other row glows once when it appears, and a terminal's row again when its
status changes. Then what is broken: a terminal whose session failed, a
health branch that failed, and your own pull request with changes requested or failing checks.
Last come what is ready for you: a terminal that finished, your own pull request that is approved
and ready to merge, pull requests awaiting your review, and a row asking you to sign in when a
pinned repo's host needs an account. The branch, pull request, and sign-in rows come from the repos
pinned to the Ship Overview (see [Ship pane](#ship-pane)). Usage limits join the list too: once an
agent's 5-hour or weekly limit passes 80% (change it with `needsYou.usagePercent`), a row such as
"Claude Code, 5-hour limit 84%" appears with a ring meter, under ready, and moves under broken as
"5-hour limit reached" at 100%; it leaves when the limit resets. Claude Code's numbers need the
status line wrapper its hook install adds, and Codex's come from its session file while the Panes
section or this list is shown (see [Setup](setup.md#usage-limits-and-your-status-line)); Copilot
reports none. A row shows a status icon, the pane's title or the repo's `owner/name`, a short
phrase ("needs permission", "main failed", "#12 needs your review"), and how long ago it started,
with more detail in its tooltip. A Claude Code session that ends its turn while background agents it started
are still running stays working rather than finished, since it picks up again on its own when they
report back. If one of those agents goes 15 minutes without any activity (change it with
`needsYou.stuckAgentMinutes`), the terminal moves under waiting as "agent may be stuck", naming the
agent in its tooltip. Both need current Claude Code hooks; the dashboard shows
an Update button when they are not. Click a row to go to the thing: its terminal, the repo's Pipelines
or Pull requests in a Ship pane, or the Accounts tab (a usage row has nowhere to go). The list shows 6 rows and then "+ N more", which expands it ("Show fewer" collapses it), and
reads "All good" when there is nothing to act on.

Right-click a Ship, usage, or sign-in row and choose **Hide until it changes** to put it away until
something about it changes, such as a new failed run, a push to the pull request, or a limit
resetting; hidden rows stay hidden after a restart. A terminal's row clears by itself when its
agent moves on. When a branch or pull request newly fails or gets changes requested, or a limit
reaches 100%, a toast appears while Bashboard has focus, and a system notification while it doesn't (the same **Notify when something needs you**
setting as for waiting terminals); rows already there at startup never toast. Ctrl+Shift+N walks
this same order (see [Attention and status](#attention-and-status)). Turn the list off with
`dashboard.sections.needs`.

**Pins**, the repo's pinned files and folders (see [Pins](#pins)), stay put just below the top
slot so the sections don't jump as pins come and go. The heading names the folder too, if it
fits.

The **clock**, which is off by default, is one line in the top slot: three
rows of dots showing the hours (24-hour), minutes, and seconds in binary, and the time as
`h:mm` beside them. Right-click the clock to show just the time or just the dots instead,
or to hide it. Drag it down among the other sections to move it there, or back to the top.
It ticks only while the panel is on screen.

The **System** section is off by default; turn it on under Ambient in
the Dashboard section of Settings. It shows CPU use with a 60 second sparkline, memory used of total,
network receive and send rates with a sparkline for each, and free space on each fixed drive, with bars that turn amber at
80% and red at 90%. CPU and network fill in on the second sample after the section starts. It
samples only while it is expanded, the panel is on screen, and the window is shown. Hover the CPU
or Memory row to see the programs using the most of it, with all of a program's processes added
together. Right-click the section to turn any of the CPU, Memory, Network, and Disk rows off or
on, or to hide the section.

The **Media** section shows what Spotify, a browser, or another media app is playing, on Windows
and Linux: the album art, title, and artist, a play/pause button with previous and next beside it,
shuffle and repeat when the app offers them, a position bar you can drag to seek, and the volume
with a mute button at the right of the section's title (scroll over the volume bar to nudge it).
The volume and mute are the system's, for the default output device, since a browser plays every
tab through one stream. On Linux they need `wpctl` (PipeWire) or `pactl` (PulseAudio); without
either, they fall back to the player's own volume, which browsers ignore.
On Linux the section follows the player that is playing; while none plays, it keeps the one it had,
and it shows nothing playing when no player is running on the session bus. It appears only while
something has a media session, and collapsed, its header keeps the title and a play/pause button.
Right-click it to turn the album art, the title, or the artist off or on, or to hide the section. The Media section is
hidden on macOS. The
`mediaPlayPause`, `mediaNext`, and `mediaPrevious` actions have no keys by default; bind them in
the Shortcuts tab, or run them from the command palette.

The **Wave**, also off by default, is a slowly turning looped line that reacts to your machine:
it weaves tighter as CPU load rises, spins faster with network traffic, and changes shape faster
as memory fills, while it slowly tumbles end over end. Hover it
for the readings. Like the clock it has no header; drag it anywhere on the panel to move it. It
keeps moving when the background animation is paused (Ctrl+Shift+A), and holds still only when
your system asks apps to reduce motion.

The **Branch** section is off by default; right-click the panel and choose Branch, or turn it on
under Git & CI in the Dashboard section of Settings. It follows the folder of the focused pane (or the last
one that had a folder) and appears only while that folder is in a git repo. Its header shows the
branch, or "detached HEAD", and the worktree's folder name; click it to open the Git pane. Below
sit a meter of how much of the size limit the branch uses (full and amber once past it) with the
line count, file count, and comparison ref; how far the branch is ahead of and behind that ref;
how many commits are waiting to be pushed to or pulled from the branch's upstream, or that it has
no upstream yet or its upstream was deleted on the remote (left out when the upstream is the
comparison ref itself); the staged, changed, and untracked file counts (left out when there are none); the branch's
latest CI run, which opens the Ship pane when clicked; and the branch's pull request, with its
number and title and a Draft, Merged, or Closed badge or its review state ("approved", "changes
requested"), which opens the Ship pane's pull requests when clicked. With no comparison ref to measure against,
a muted "no comparison ref" line replaces the meter and the ahead and behind counts. It updates
when the repo changes and when an agent working in the folder stops, and checks CI again only
while a run is in progress.

**Favorites** are folders you open terminals in often. By default they live behind the
heart button in the panel's top bar, which drops a list that filters as you type;
Ctrl+Shift+O opens the same list in the middle of the window. Enter or a click opens the selection
as a split of the focused pane, and Ctrl+Enter or Ctrl+click opens it collapsed. The **+ Add**
button beside the filter adds the focused terminal's folder (and its shell, when that is not the
default); it is grayed out when that folder is already a favorite. When the focused pane has no
room for another split, a toast says so and the terminal opens collapsed.

The list also manages your favorites: F2 or the row's **✎** renames the selected one, and
Delete (once the cursor is at the end of the filter text) or the row's **×** removes it. Right-click a row
for Open, Rename, and Remove.

Turning Favorites on under Start work in Settings lists them on the panel instead, above the
terminals, where rows can be renamed, removed, and reordered by dragging, and the
section's "+" adds the focused folder. Below them, **Recent** lists up to five folders from Claude
sessions that are not already favorites, each with a star to promote it. While the section is
shown, the top bar's heart button is not.

When a terminal starts waiting while the panel is hidden, the panel peeks open from its side
over the panes for a few seconds and stays while the pointer is over it; `dashboard.peekOnWaiting`
turns this off (see [Settings](settings.md#settings)).

### Layouts

**Layouts** save the active tab's arrangement of panes under a name: each pane's kind, its folder
and shell (for terminals), its collapsed state, and how the panes are split. Scratch pads are
saved as panes but open empty. By default they live behind the grid button in the panel's
top bar, and Ctrl+Shift+R opens the same list in the middle of the window; both filter as you
type, and Enter or a click opens the selection. The **+ Save** button beside the filter turns it
into a name field: type a name and press Enter to save, or Escape to go back to the list. The row
under the name says "Replace" when a layout already has that name (any capitalization), so you
see it before you press Enter. F2 or the row's **✎** renames the selected layout, and Delete or the row's **×**
removes it after the row asks "Remove?" (Enter confirms, Escape keeps it). Right-click a row for
Open, Rename, and Remove.

Turning Layouts on under Start work in Settings lists them on the panel instead, below
Favorites. Each row shows the name and pane count; click it to open the layout, and use the row's
buttons to rename it or remove it (removing asks first). The section's "+" asks for a name and
asks again before it replaces an existing layout.

Opening a layout adds a tab named after the layout and leaves your other tabs alone. Layouts never
store Claude sessions, so opening one does not resume Claude. Layouts are kept in `layouts.json`
next to `settings.json`; it is plain JSON you can edit by hand, and the panel updates when you
save it.

### Containers

The **Containers** section of the dashboard lists Docker and Podman containers, grouped by Compose
project; a container with no project is its own row. Bashboard finds the `docker` and `podman` CLIs
on `PATH` at startup, so Docker Desktop or Podman has to be installed. An engine whose CLI is
missing is left out. One that is installed but not running shows as "Docker is not running" or
"Podman is not running", with a Start button at the right when Bashboard can start it, and
Bashboard checks it again every 10 seconds while the section or a Containers pane is on screen,
and less often, down to every 5 minutes, while neither is. The section appears while
an engine is found and `dashboard.sections.containers` is on (see [Settings](settings.md#settings)).

Each row shows the project's name and how many of its containers run ("1 of 2"). A project with
a single container shows a Start or Stop button on hover, and right-clicking a row starts or stops
a whole project. A project that exists on both engines is one row. Click a row to open the
Containers tab with that project expanded, where each container can be started or stopped. The Manage button (an arrow
leaving a square) in the section's header switches to a Containers tab that is already open, or
adds one. The eye button beside it hides projects with nothing running (a project with even one
of its containers running stays), and shows them again; the choice is saved with the workspace.

The **Containers pane** has a heading for each engine that is available, Docker and then Podman,
and its projects expand to their containers. An engine's heading has a Start or Stop button for
the engine itself. Stop asks first, since it stops every container on that engine and shuts the
engine down for other apps too; the dashboard offers only Start. Bashboard starts Docker Desktop
with `docker desktop start` (or by launching Docker Desktop, which it can then only start, on
versions before 4.37) and Podman with `podman machine start`. On Linux it uses `docker desktop
start`, or `systemctl --user start` on a `docker-desktop.service` or rootless `docker.service`
user unit. When Docker's only unit is the system `docker.service`, which needs root, the heading
shows `sudo systemctl start docker` with a Copy button for you to run yourself; Bashboard never
runs it. Other setups, such as Docker Engine inside WSL, get no buttons. A container row shows its service or container name,
image, status text, and published ports, which open `http://localhost:<port>` when clicked, and its
CPU and memory, refreshed every 5 seconds while the pane is on screen. Start, Stop, and Restart act
on a container or on a whole project; every row shows its buttons, grayed out when they do not apply,
such as Start on a running container. Logs opens a panel beside the list that follows the output,
starting with the last 500 lines and keeping the most recent 5000; scrolling up pauses following
until you scroll back to the end. The − and + buttons in its header, or Ctrl+wheel over it, zoom
the log text, and the next logs panel starts at the zoom you last chose. A container started by
Docker Compose from a folder on this machine also gets a **Fix with agent** button there, which types the last 150 lines of
its log, with the container's name and image, into an agent terminal in the project's folder (the
same hand-off as the Ship pane's, without Enter). Shell opens a terminal split beside the pane, running `bash` in
the container when it has one and `sh` otherwise, titled with the container's name. It needs a
running container. A right-click on a PostgreSQL, SQL Server, MySQL, or MariaDB
container that publishes a port also offers **Open in Database**.

Container shells are not restored on relaunch and are not saved in layouts. The Containers pane
itself is.

### Ports

The **Ports** section of the dashboard lists what is listening for connections on your machine,
so a dev server started in the background (by you or by Claude) never goes unnoticed. Each row
shows the port, the program, and, when it was started from one of your panes, that pane's name.
Ports started from panes come first. The dot is green for a port only this machine can reach and
amber for one open to your network. Hover a row for its full command line, folder, process id,
and how long it has been up. A port that opens while you are watching flashes once.

Click a row to jump to the pane that started it, or, for one no pane started, to see it in the
Ports tab. Right-click a row to open it in your browser, copy its URL, command line, folder, or
process id, or **Stop** it. Stop asks first, then ends the program and everything it started.
The section lists dev servers: anything started from a terminal or by a program like node,
python, or dotnet. Other apps that listen, such as a music player or a sync client, are counted
in a "+ N other programs" row that opens the Ports tab, and system services and Bashboard itself
are left out. The section lists up to 10 ports and counts the rest in a "+ N more" row; set how
many under **Ports listed** in the Dashboard section of Settings. The Manage button (an arrow
leaving a square) in the header opens the Ports tab.

The **Ports pane** lists every listening port in columns (port, program, the pane that started
it, address, process id, and uptime), sorted by port; click a column header to sort by it, and
again to reverse. The Pane column is left out when no listed port was started from a pane. Each
port's folder gets its own column when the pane is wide enough, and sits beneath the row
otherwise; tick **Command lines** to show each full command line under its folder. Each row has
**Open**, **Go to pane**, and **Stop** buttons, a double-click opens it in a [Local Browser](#local-browser) pane
beside the Ports pane, and a right-click gives a menu like the dashboard's, with **Open in Local Browser** and **Open in system browser**,
and **Open in Database** on a database server's row.

Type in the filter to narrow the list by port, program, command, folder, or pane name (Escape
clears it). Tick **Started from a pane** to list only ports your panes started, and tick **Windows services** (**macOS services** on a
Mac) to include the system's own ports, dimmed. On a Mac those are the services macOS runs for
you, such as AirPlay Receiver on ports 5000 and 7000. On Linux the daemons owned by root or another
system account keep their sockets out of an ordinary user's sight, so the list holds your own
programs only, and **Linux services** appears only when Bashboard runs as root and can see them. Opening the pane from the dashboard on a port no pane started unticks **Started from a
pane** for you. Any pane can also become a Ports pane from its kind menu.

## Local Browser

A **Local Browser** pane shows a dev server's page beside the terminal that runs it, with a Console
and a Network panel one click away. It opens `localhost` and `127.0.0.1`, over `http` or `https`,
on any port, and local `.html` and `.htm` files (Windows only); anything else is refused, so it is
not a general browser. Open one from the
kind menu at the top left of any pane, from the Launch menu (**b**), with `bb browse` (see
[Pane CLI](#pane-cli)), from a Ports pane row (**Open**, or a double-click), from the **Open in
Local Browser** entry in the port and container menus, or by Ctrl+clicking a `localhost` link in
a terminal. Ctrl+Shift+click on such a link, and **Open in system browser** in the menus, use your
system browser instead.

The Local Browser is Windows only. On macOS and Linux every Local Browser entry point opens your
system browser instead, `bb browse` refuses `.html` files, and a saved workspace or layout that
holds a Local Browser pane opens without it.

**Address bar.** Type a bare port (`5173`), `:5173`, `localhost:3000/app`, or a full URL; a missing
host means `localhost`, and a missing scheme means `http`. An `http` address on a port that only
speaks https opens as `https`, so a port tile or a bare port works for an https server too; the
same goes for **Open in system browser**.
Suggestions list your bookmarks, the ports that are listening, and
addresses you visited recently; use the arrows and Enter, or Escape to put the page's address back.
Back, Forward, and Reload sit to its left (Shift+click Reload to bypass the cache), and Home opens
the `localBrowser.homeUrl` setting, or the start page, a list of listening ports and bookmarks,
when that is empty. If nothing is listening on the port, the pane says so and offers Retry.

**Local HTML files.** The address bar also takes the path to an `.html` or `.htm` file, written as
`C:\reports\q3.html`, `C:/reports/q3.html`, a Git Bash path such as `/c/reports/q3.html`, a path
starting with `~/`, or a `file:///` URL. The address bar then shows the file's own path. A file also
opens from `bb browse <file>` (see [Pane CLI](#pane-cli)) and from **Open in Local Browser** in the
Files pane's menu for an `.html` or `.htm` file. Saving the file reloads the page; with
`localBrowser.reloadOnChange` off, a "Changed on disk" notice with a Reload button appears instead.

Each file page shows a trust badge in the toolbar. **Trusted** is a file in one of your trusted
folders, which may reach any host; framed by a page from a folder above the trusted one, it gets
that page's limits. **Local** is any other file on this machine, which may reach its
own folder, common CDN hosts, and the hosts allowed for its folder. **Downloaded** is a file Windows
marks as downloaded from the internet, even inside a trusted folder; it is kept apart from the
folder's other pages and can never reach a service on this machine. When a page's request to a host
is refused, a bar under the toolbar lists the host with an **Allow** button, which allows it for the
whole folder and reloads (asking first on a Downloaded page or for a local service). A file page
never navigates to another site by itself; the pane offers an **Open** button that sends the address
to your system browser. The rules and the settings behind them are in
[Settings](settings.md#local-browser).

**https.** An https page loads only when Windows trusts its certificate; there is no "proceed
anyway". When it doesn't, the pane says so and names the fix: for an ASP.NET Core project, run
`dotnet dev-certs https --trust` once, then Retry. Or use the project's `http` launch profile. In a
narrow pane the address field takes a row of its own under the buttons.

**Bookmarks.** The star saves or removes the current page, and **Bookmarks** lists them. They are
kept in `settings.json` under `localBrowser.bookmarks` (see [Settings](settings.md)).

**DevTools.** The **DevTools** button, with a badge counting errors, opens a drawer you can resize
by dragging its top edge. **Console** shows what the page logs, with filters for log, info, warn,
and error, a text filter, **Clear**, and **Preserve log** (the console clears whenever the page
navigates unless it is ticked). **Network** lists each request with its method, status, path, type,
size, and time, with type and text filters; click a row for its headers and response body (JSON is
indented). **Split**, on by default, shows Console on the left and Network on the right at the same time (turn it off to show one panel at a time by tab);
drag the line between them to change their widths.

**Device sizes.** The device menu fits the page to Phone, Phone large, Tablet, Laptop, or Desktop
dimensions, scaled down to fit the pane when it is larger, with **Rotate** to turn it sideways.
Responsive fills the pane.

On a loopback page, a link to another site opens in your system browser and the pane stays where it
was; so does a page that redirects to one. Frames inside a loopback page load only local addresses
too, and the Console notes each one it stopped. Frames inside a file page load what its trust level
allows (see Local HTML files above). Pages that forbid framing (`X-Frame-Options` or
`frame-ancestors`) still show, since Bashboard lifts that restriction for local pages only. Pages
can't open new windows: a clicked link meant for a new tab opens in your system browser when it
leads to another site, and otherwise the pane offers an **Open** button (**Open here** for a local
address). Downloads are not supported. Bashboard's own keys keep working while the page has focus,
except the terminal's copy and paste, which the page keeps. A page keeps its state (what you typed,
where you scrolled) while its tab is hidden, the pane is collapsed, or another pane is zoomed. The
page, drawer, and device size are restored on relaunch; a pane closed on its start page reopens on
it.

## Database pane

A **Database** pane runs SQL against a saved database beside your terminals, to check what a
migration did or what a failing test saw. It opens PostgreSQL (including Azure Database for
PostgreSQL and Amazon RDS), SQL Server (local, Azure SQL, and RDS), MySQL (5.7 and later,
including RDS), MariaDB (10.5 and later), and SQLite files. Open one from Launch (Ctrl+Shift+L, then **d**), from the kind menu
at the left of any title strip, or with the `openDatabase` action, which has no default key (bind
one in Settings or the Shortcuts tab). Each pane is its own connection and query, so two can sit
side by side, and opening one always makes a new pane.

The toolbar has a button that shows or hides the schema tree, a connection picker, a database
picker (for PostgreSQL, SQL Server, and MySQL), **New**, **Import from repo**, **Edit**, **Connect**
(**Disconnect** while connected), **Run**, **Cancel**, and **History**. The pane connects when you pick a connection, and tries once
more on relaunch.

### Connections

**New** starts a connection to a SQLite file (pick **Browse**) and has an **Engine** choice for
PostgreSQL, SQL Server, or **MySQL or MariaDB** (one engine for both), which ask for a host, port,
database, and user. MySQL's port is 3306 and its user defaults to `root`; its Database can stay
empty, and a query then names its tables with their database (`shop.orders`) or runs `USE shop`
first. **Sign in with** is **Password**, **Windows authentication** (SQL Server on Windows),
**Token command**, or **None** (PostgreSQL and MySQL).

To start from a connection string instead, paste it into **Connection string** at the top of the
New dialog and press **Fill in** (or Enter). It takes a SQL Server (SqlClient) or PostgreSQL
(Npgsql) keyword string or a `postgres://` or `mysql://` URL, and opens the dialog filled in, the same way as a
string from [Import from repo or an agent](#connections-from-a-repo-and-from-agents): it lists
what the parser left out, says when the engine was guessed (a string either engine could read is
taken as SQL Server unless PostgreSQL is chosen), and keeps a password from the string without
showing it.

- **Password.** Type it in the dialog and tick **Save password** to keep it in the OS credential
  store (on Linux with no keyring, in a file only you can read, after asking once). Unsaved, the
  pane asks when it connects, and remembers the password until you quit Bashboard so a dropped
  connection reconnects without asking. A wrong password asks again, showing the server's message.
- **Token command.** For cloud sign-in that issues short-lived tokens: a program and its arguments,
  one per line, run without a shell each time the pane connects, whose first line of output is the
  password (an access token, for SQL Server). **Fill from a preset** offers Azure SQL and Azure
  Database for PostgreSQL with Microsoft Entra, and Amazon RDS IAM (PostgreSQL or MySQL); replace
  the `<region>`-style placeholders it leaves. Any other command works too, such as `op read` or
  `pass`. A command that fails shows its error in the pane's Messages. On MySQL the token goes as a
  clear-text password, so the connection must use TLS and fails under **Disable**.
- **TLS.** **Prefer** (the default for `localhost`) encrypts when the server offers it without
  checking its certificate; **Require** encrypts the same way; **Verify** (the default for any other
  host) also checks the certificate against your system's store, plus the **CA file** you give. RDS
  needs Verify with Amazon's `global-bundle.pem` as the CA file. **Trust server certificate**, which
  a local SQL Server with a self-signed certificate needs, skips the check and warns that anyone in
  between could pose as the server.
- **Read only** opens a SQLite file so it cannot be changed. For PostgreSQL and MySQL it asks the
  server not to allow writes, which a query can undo; SQL Server has no such mode, so there it makes
  the pane confirm every write (a login with only read rights is the real guarantee).
- **Allow agents to query (bb db query)** lets an agent in any pane run read-only SQL on this
  connection without ever seeing its password. It is off by default and warns when ticked; see
  [Connections from a repo and from agents](#connections-from-a-repo-and-from-agents).
- **Test** connects and reports the server version, or the error, without opening a pane.

A **Tag** (dev, test, or prod) and a **Color** draw a band across the top of the pane's title strip
(green for dev, amber for test, red for prod), so a pane on the wrong database is hard to miss.
Connections are saved in `connections.json` beside the settings file, shared by every pane, and
hold no passwords. A SQL Server host can be `host\instance`. To delete one, press **Edit**, then
**Remove**; after you confirm, its saved password and its query history go with it, and the pane
returns to choosing a connection.

### Schema tree and the editor

Once connected, the tree at the left lists the server's databases (PostgreSQL, SQL Server, and
MySQL) or a SQLite file's tables, views, and indexes. A MySQL database holds the folders Tables,
Views, Procedures, and Functions directly, since a MySQL database is its schema. Click a row to
expand it and load the next level; a table opens to its
columns, with their types and a **PK** on primary keys, and an Indexes folder. The filter box above
narrows the names loaded so far. Double-click a name, or press Enter, to put it in the editor,
quoted for the database. A table or view's right-click menu offers **Select top 1000**, **Count
rows**, **Copy name**, **Insert name at cursor**, and **Refresh**; the first two add the query to
the editor and run it. Drag the divider at the tree's right edge to widen or narrow it. A pane
narrower than about 560 px keeps the tree behind the toolbar button.
For PostgreSQL, SQL Server, and MySQL, the database picker in the toolbar switches databases:
PostgreSQL reconnects, and SQL Server and MySQL run `USE`.

Type SQL in the editor, which completes keywords, the tables the tree has loaded, and their columns,
and press:

- **Ctrl+Enter** or **F5** to run the selection, or with none the statement the cursor is in
  (statements end at a `;`; on SQL Server, the batch between `GO` lines)
- **Ctrl+Shift+Enter**, or the **Run** button, to run everything in the editor
- **Esc** to cancel a running query

With more than one statement in the editor and nothing selected, the statement the cursor is in
(on SQL Server, its `GO` batch) gets a faint accent bar and tint, so you can see what
**Ctrl+Enter** (Cmd+Enter on macOS) will run. The highlight goes away with a selection, which runs
instead.

Several statements run in order; the script stops at its first error, and the word where the
database reports it is underlined in the editor. SQL Server scripts can use `GO` lines (with an
optional count, `GO 3`) and `PRINT`, as in SSMS. MySQL scripts can use `DELIMITER` lines, as in
the `mysql` client, so a procedure or trigger body that holds `;` runs as one statement, and a
statement's warnings appear in Messages. Transactions carry across runs in the same pane,
and an "In transaction" marker shows while one is open. **Cancel** stops a PostgreSQL, MySQL, or
SQLite query; SQL Server cannot cancel one, so it closes the connection (its temp tables and settings go
with it) and the next run reconnects, which the pane says. MySQL does the same when the server has
not stopped the query five seconds after Cancel. The editor's text is saved as you type
and comes back on relaunch.

Before it runs, the pane asks about statements that can do damage: an `UPDATE` or `DELETE` with no
`WHERE`, `DROP`, `TRUNCATE`, and `ALTER` (turn this off with `database.confirmWrites`), and every
write on a connection tagged **prod** or a read-only SQL Server one. The popup lists the
statements and the connection and keeps Cancel focused. It reads only each statement's first
keyword, so it can miss a write hidden in a function and flag a harmless one.

### History

**History** lists the queries that ran on the pane's connection, newest first, so you can get back
a query you wrote an hour ago or yesterday. Each line shows when it ran, a one-line summary of the
SQL (hover for all of it), and how it went: "12 rows", "cancelled", "error" (hover for the message),
or "done". Queries an agent ran with `bb db query` are in the list too, with an **agent** badge, so
you can see what it asked of the database. Type in the filter box to narrow the list by the SQL,
use Up and Down, and press Enter or click to put a query in the editor on a paragraph of its own;
it is not run until you run it. Running the same text again replaces its line instead of adding
another. Bashboard keeps the last 500 per connection, including queries that failed or were
refused, and **Clear history** (it asks first) empties the list. Removing a connection removes its
history.

### Results

Each statement that returns rows gets a result tab, beside a **Messages** tab with notices such as
"3 rows affected", server messages, errors, and how long the run took. A result shows as a **Grid**
or as **JSON** (an array of objects); the toggle is per result. The **−** and **+** buttons beside
it, or Ctrl+wheel over the results, zoom the grid, JSON, and Messages together, and the **×** at
the far right clears the results and messages.

The **Filter rows** box above a result keeps the rows where any column's text contains what you
type, ignoring case; `NULL` never matches. It works on the grid and on the JSON view. Ctrl+F in
the grid (Cmd+F on macOS) moves to it, and so does the Find key (Ctrl+Shift+F, Cmd+F on macOS)
while a result is showing. Esc clears the box, and a second Esc goes back to the grid. Each result
keeps its own filter, a new run clears it, and the footer leads with "3 of 120 rows match". The
filter looks only at the rows fetched so far, and **Export** still exports all of them. In the
grid:

- Click a header to sort the fetched rows (ascending, descending, then back to the original
  order), drag its edge to resize the column, and double-click the edge to fit the column to its
  widest value. Sorting is local, so it reorders only the rows
  fetched, and a note says so.
- Click a cell, drag or Shift+click a range, or use the arrow keys. **Ctrl+C** copies the
  selection as tab-separated text, which pastes into a spreadsheet, and **Ctrl+Shift+C** adds the
  column names. **Ctrl+A** selects every fetched cell.
- Double-click a cell, or press **Enter** on it, to read its whole value, formatted when it is
  JSON, with a **Copy** button. Long text and binary values are cut in the grid (binary shows as
  hex), and the viewer loads the whole value.
- Press **Shift+Enter** on a cell to see its whole row, one column per line with its type, in a
  window titled "Row 3". **Copy as JSON** copies the row, and **Previous** and **Next** (or Up,
  Down, Page Up, and Page Down) step through the rows as the grid shows them, sorted and filtered,
  and the grid's selection follows. Esc closes it.
- `NULL` is drawn apart from an empty string.

Big integers, exact decimals, dates, and UUIDs show as text so no digit is lost; a MySQL zero date
shows as the server stores it (`0000-00-00`). One exception:
SQL Server `money` and `smallmoney` values past about 900 billion lose their last digits, so
cast them to `decimal` in the query.

The footer shows the row count, "more available" when rows remain, and the run's time. A result
reads 1,000 rows at first; **Fetch more** reads the next 1,000, and **Fetch all** reads the rest,
up to 100,000 rows. Only a script's last result can fetch more, since the connection holds its
place for that one. **Export** copies or saves the fetched rows as CSV, JSON, Markdown (handy for
pasting into an agent's prompt), or SQL `INSERT` statements, each to the clipboard or a file; a
clipboard export over 1,000 rows asks first, and the `INSERT` names the table you last chose
**Select top 1000** on. While a result shows "more available" and holds no more than the most rows
kept, the Export menu also has **Save all rows to file**, in the same four formats. It writes the
fetched rows and then reads the rest of the result straight to the file, without the row cap and
without running the query again, and long values are written whole. The footer counts the rows
written ("Exporting 120,000 rows..."), the toolbar's **Cancel** or Esc in the editor stops it, and a
canceled or failed export leaves no file. Afterward the result has no more rows to fetch, and the
grid keeps only the rows it had fetched. If **Fetch more** has read past the most rows kept, run the
query again to save all rows. On SQL Server, canceling closes the connection, as canceling a
query does. Set the page size, the most rows kept, and a query timeout in the Database
section of Settings (`database.rowLimit`, `database.maxRows`, and `database.queryTimeoutSeconds`;
see [Settings](settings.md#database)).

### Connections from a repo and from agents

**Import from repo**, in the toolbar, scans the repo open in the tab for connection strings: the
`ConnectionStrings` in `appsettings.json` and `appsettings.<Environment>.json`, .NET user secrets
(through the `UserSecretsId` in a project file), and `.env` files (`DATABASE_URL`, and keys ending
`_DATABASE_URL` or `_CONNECTION_STRING`). The list shows each find with the file it came from,
"password found" when the file holds a password, and **Add**, or **Update** when you already have a
connection to that server. Pick one to review it in the connection dialog, which is filled in and
shows what the parser left out (pooling and timeout settings, say); nothing is saved until you
press **Save**. Bashboard reads the password itself and never shows it: **Test** uses it, and
**Save password** decides whether it goes to the OS credential store or is kept until you quit.
Names come from the project and the setting (`Api Default`), and the environment in the file name
sets the tag: `Development`, `Local`, and user secrets are dev; `Test`, `Staging`, and `QA` are
test; `Production` is prod, which also starts the connection read only. Canceling a connection
dialog leaves its row in the list, and closing the list forgets the passwords of whatever you did
not save.

The first time a Database pane is shown in a repo that has connection strings you have not saved,
a slim bar under the toolbar says so ("2 connection strings in api aren't saved") with **Review**,
which opens the list, and **Dismiss**, which hides the bar for that repo until the unsaved set
changes (until you quit Bashboard). The check reads no passwords and opens nothing on its own.

**Connection strings from an agent.** When an agent finds database credentials in a repo, it can
run `bb db add` to offer them: the same dialog opens, filled in from a SQL Server (SqlClient) or
PostgreSQL (Npgsql) keyword string or a `postgres://` or `mysql://` URL, and the agent waits for
you to save or cancel. If the string could be either engine, the dialog says it was guessed, so
check it. `bb db
import` offers the repo's candidates the same way. An agent never saves a connection itself.

**Agent access.** With **Allow agents to query (bb db query)** ticked, an agent runs `bb db list`
to see the connections it may use and `bb db query <connection> "<sql>"` to read from one. Each
query uses a session of its own, stops at `database.rowLimit` rows (or the agent's `--limit`), and
never sees the password, so a connection whose password Bashboard does not hold yet fails with a
message to connect to it once in a pane. Read only is only as strong as the database makes it:
SQLite opens the file read only, but for PostgreSQL, MySQL, and SQL Server Bashboard refuses SQL
that looks like a write, which can miss one hidden in a function or dynamic SQL, so use a login with
only read rights. PostgreSQL scripts that start `SET`, `BEGIN`, `COMMIT`, `DO`, `CALL`, or similar,
use `set_config`, or use `U&` escapes are refused too, and so are MySQL scripts that start `SET`,
`START`, `BEGIN`, `COMMIT`, `ROLLBACK`, `CALL`, `PREPARE`, or `EXECUTE`. Whatever the agent reads goes into its
conversation, so tick the box only for databases you are happy to show it.

**Showing you the data.** Ask an agent "show me what's in the widgets table in test" and it can run
`bb db open test "select * from widgets" --run`: a Database pane opens beside the agent's pane on
that connection, with the query in its editor, and runs it, asking for the password if Bashboard
does not hold it. The results are in your pane, not the agent's conversation, so this works on any
saved connection, agent access or not. `--run` runs only SQL that reads, as `bb db query` does;
without it the SQL just waits in the editor for you.

Either command takes a connection's name or id, or a few words that describe it. Each word must
match the connection's tag (`test` also matches staging, qa, and uat; `prod` matches production
and live; `dev` matches development and local), its name, host, database, or SQLite file name. When
several match, the ones the current repo's config files point at win, and a connection a repo file
names (`appsettings.Staging.json`, `.env.test`) also matches that file's name and environment. If
it is still a tie, the agent gets the list and picks by name.

### Opening a database from elsewhere

- In the Files pane, a `.db`, `.sqlite`, `.sqlite3`, or `.db3` file's menu has **Open in Database**,
  which saves a connection named after the file the first time. Dropping such a file on a Database
  pane (see [Dragging paths](#dragging-paths-onto-terminals)) opens it there.
- In the Containers pane, a PostgreSQL, SQL Server, MySQL, or MariaDB container that publishes a
  port has **Open in Database** in its right-click menu, and so does a database server's row in
  the Ports pane or the dashboard's Ports section. Each opens a Database pane with the connection
  dialog filled in (host `localhost`, the port, and the image's usual user and database); nothing is
  saved until you save it, and connecting asks for the password.

Ctrl+W on a pane whose editor has text asks first, since closing deletes the query; closing a
tab lists such panes too, and the kind menu asks before replacing one. A layout opens its Database
panes with the same connection, database, and tree state, and an empty editor. On relaunch a pane
connects once on its own; if it needs a password you have not saved, it says so and **Connect** asks.

## Codex, Copilot, and local AI models (preview)

Besides Claude Code, Bashboard follows OpenAI Codex and GitHub Copilot CLI sessions. Their status
dots, waiting and done markers, pane borders, notifications, Panes cards, and resume on relaunch
work the way they do for Claude Code once that agent's hooks are installed (see
[Agent hooks](setup.md#agent-hooks)). A card leads its model line with the agent's name, for
example "Codex · gpt-5.5 · 112k / 272k". Install each agent's hooks from the footer button
in the dashboard ("Install Codex hooks (preview)", "Install Copilot hooks (preview)") or the setup wizard's Coding
agents step. Codex asks you to trust the hooks the next time it starts.

Codex, Copilot, and Local AI models are a preview, built without a Codex or Copilot setup to test
against, so reports are welcome. Open an issue from the agent report template on GitHub with the
agent's version, a sample of its hook payloads, and a few transcript lines (see
[Reporting a problem with an agent](setup.md#reporting-a-problem-with-an-agent)).

### Local AI models

The **Local AI models** section of the dashboard lists the model servers that answer on this machine,
Ollama and LM Studio, and the models each has loaded: its name, where it runs, its context length,
and the time until it unloads. It appears only while a server answers, and says "No model loaded"
for a server with nothing in memory. A context length under `localModels.minContext` (64000 by
default) is shown in a warning color, since coding agents need about that much; hover it for the
fix, which is to raise Ollama's `OLLAMA_CONTEXT_LENGTH` environment variable and restart Ollama.
Set `localModels.minContext` to 0 to turn the warning off, and `localModels.ollamaUrl` or
`localModels.lmStudioUrl` to look for a server at another address (see
[Settings](settings.md#settings)). Hide the section with `dashboard.sections.localModels`.

While Ollama answers and `ollama` is on your `PATH`, the Launch menu gains an entry for each
detected agent, such as "Claude Code on a local model". Each is a submenu of your installed Ollama
models; picking one opens a new terminal and types
`ollama launch <agent> --model <model>`, so the agent runs against that model.

## Attention and status

When a terminal starts waiting or rings the bell, its pane border (or its card, if collapsed)
pulses until you look at it, and the taskbar button flashes if the window is unfocused. A
terminal you are already looking at (the focused pane in a focused window) is not marked.
While Bashboard is in the background, a terminal that starts waiting also shows a system
notification; click it to jump to that pane. The same setting covers the notification for a
branch or pull request that newly needs you (see [Dashboard](#dashboard)). Turn **Notify when
something needs you** off in Settings (`terminal.notifyWhenWaiting`) to stop them. On macOS, the first notification asks for
permission; if you deny it, change that in System Settings, Notifications, Bashboard.

A waiting terminal's dashboard card glows faintly in the accent color for as long as it waits,
whether or not you have looked at it.

A waiting terminal shows why: the pane card, the status dot's tooltip on the title strip, the
tab's tooltip, and an external session's row carry the message the agent sent with its hook (for
example that it needs your permission to use a tool), or, for a terminal without hooks, the one in
the program's own status report, or "Waiting for you" when there is none.

Without hooks, Claude Code 2.1.295 or later and Codex still report working, waiting, and done
through the terminal itself, once the terminal answers their probe, and the pane shows them the
same way. That needs the terminal's reply to reach the program, which works on macOS and Linux; on
Windows the reply does not reach the program, so status comes from hooks. The dashboard's session details
(model, context, and resume) still need hooks. When both report, the hooks win; if the hooks go
quiet for 2 minutes while the program says it is working or waiting, the terminal's own report
wins.

Running `claude` in a pane names its card after the session and shows when it is working, usually
within about 10 seconds. Codex and Copilot sessions appear in the pane where the agent sent its
first hook.

Ctrl+Shift+N jumps to the next thing that needs you, across all tabs, in the order of the
dashboard's Needs you list: waiting terminals first, oldest first, then failed terminals and
broken branches and pull requests, then finished terminals, approved pull requests, review
requests, and a sign-in. It switches to a terminal's tab and expands a collapsed card (which ends
that tab's zoom); when the terminal is hidden by a zoom, the zoom moves to it and the tab stays
zoomed. For a branch or pull request it opens the repo in a Ship pane, and for a sign-in the
Accounts tab. Rows you hid are skipped. Repeated presses walk the list. Set `needsYou.walkAll` to
`false` to visit only terminals. When nothing needs you, it cycles through the terminals running an
agent session (Claude Code, Codex, or Copilot) instead.

When an agent session's turn ends, its `Stop` hook marks the terminal `done` unless you are
looking at it. The status dot becomes a still green check mark on the terminal's title strip,
card, and tab. It clears when you focus that pane (typing in it focuses it), or
as soon as the session starts working or waits. `done` applies to terminals only, raises no
pulse, taskbar flash, or peek, and is not saved, so restored terminals start without it.

A long shell command marks its terminal the same way, with no agent session needed. A command that
runs at least `terminal.doneAfterSeconds` and finishes while you are not looking at the terminal
marks it `done`, or `failed` (a still red cross) when it exited nonzero; Ctrl+C is not a failure.
Only a shell with the lines from
[New panes in the current folder](setup.md#new-panes-in-the-current-folder) (Git Bash, or bash 4.4
or later, zsh, or fish on macOS and Linux) reports commands; PowerShell and Command Prompt do not. A bound
agent session's own status takes precedence.

A CI run on a terminal's branch marks it the same way; see
[Runs on a terminal's branch](#runs-on-a-terminals-branch).

## Cloud context chip

With **Cloud context chips** on (in the Terminal section of Settings; off by default), a terminal's title strip shows a small chip, just left
of its pin button, naming the AWS profile and region the shell is using, such as
`aws prod-admin · us-east-1`. The terminal's card in the dashboard shows the same chip. The profile
and region come from the shell's `AWS_PROFILE` and `AWS_REGION` (or `AWS_DEFAULT_REGION`), so each
pane shows its own, and the chip follows the shell when you switch profiles. A region with no
profile reads `aws default · us-east-1`. The chip is hidden while neither is set.

The chip is gray, and red when the profile matches the production pattern (`prod|prd|live` by
default, matched ignoring case). Hover it for the provider, profile, and region.

The chip needs the shell lines from
[New panes in the current folder](setup.md#new-panes-in-the-current-folder) in Git Bash, bash, zsh,
or fish; PowerShell panes report without setup, and Command Prompt panes show none. `cloud.badge` and
`cloud.productionPattern` are in [Settings](settings.md#settings).

## Command palette

Ctrl+Shift+P opens one list over your panes, tabs, favorites, layouts, the focused repo's pins and
worktrees, and the actions, each with its keys. The actions include Open the Containers tab, Open
the Ports tab, and Open the Ship tab (the Ship [Overview](#overview)), which switch to that pane or
add a tab holding one. **New worktree...** creates a [worktree](#new-worktree) for the focused
repo, and **Check for updates** checks for a new version as the About tab's button does. Typing filters the list fuzzily, and a leading `>`
shows only actions. Enter focuses a pane, switches to a tab, opens a favorite, layout, pin, or
worktree, or runs an action; a favorite or worktree opens as a split, or collapsed with Ctrl+Enter.
With an empty box, your recent picks come first.

## Sessions

The Sessions dialog lists your Claude Code, Codex, and Copilot sessions, past and running, and
resumes one with a click. Open it with the clock button on a terminal's title strip (shown when
the pane is focused or under the pointer), or with **Resume session** in the command palette. It
has no default key; bind the `openSessions` action in the Shortcuts tab to give it one.

Opened from a terminal, or from the palette while a terminal is focused, the **Only <repo>** box
at the top is checked, so the list shows only that repo's sessions, including those from its
worktrees and subfolders. Outside a git repo it reads **Only this folder**. Uncheck it to see every
session. With another kind of pane focused, the box is unchecked and disabled.

Sessions are grouped by when they were last active, newest first. Each row shows the title, the
agent (CC, CX, or CP) when more than one agent has sessions, the folder, the branch, and how long ago it ran, with a dot when it is
running now. Type to filter by title, first or last prompt, or folder; every word has to match.
When more than one agent has sessions, chips under the search box filter by agent, and when sessions used more than one
model, a model menu beside them narrows the list to one. Up and Down
move the selection, Enter resumes, and Escape closes.

Clicking a running session focuses its pane. Clicking a past session runs its resume command
(such as `claude --resume <session id>`) in the terminal you opened the dialog from when that
terminal is idle at its prompt in the session's folder, and otherwise in a new terminal opened in
that folder. Claude Code finds a session by the folder it ran in, so if that folder is gone (a
deleted worktree, say) the row says so, and resuming opens in the repo's main folder with a
warning that Claude Code may not find it there. Right-click a row to resume it, copy its session
id or resume command, or open its folder in File Explorer.

Claude Code deletes transcripts older than its `cleanupPeriodDays` setting, 30 days by default,
so the list reaches back only that far for Claude Code sessions.

## Find and links

Ctrl+Shift+F opens a find bar over the top-right of the focused pane. Matching is
case-insensitive and updates as you type; Enter moves to the next match and Shift+Enter to the
previous. Esc closes the bar and returns focus to the terminal. The bar also closes when its
pane closes or collapses, or when focus moves to another pane.

Ctrl+click a link in terminal output to open it in your browser. Only `http` and `https` links
open; other schemes are ignored. A link to `localhost` or `127.0.0.1` opens a
[Local Browser](#local-browser) pane beside the terminal instead (on macOS and Linux, which have no
Local Browser, it opens your system browser), and Ctrl+Shift+click sends it to your system browser.

## Text size

Ctrl+= (or Ctrl+numpad +) enlarges text, Ctrl+- shrinks it, and Ctrl+0 resets it to 14. Each
step is 1 px, from 6 to 48, and is saved to `font.size` in `settings.json`. It applies to every
terminal and to the text in other panes (file lists, previews, diffs, scratch pads, Search's
code lines, and container logs); each pane's own zoom buttons adjust from there. The app's buttons,
bars, and titles follow Interface size in Settings instead.

## Background and effects

The Background choice in the Settings tab picks what draws behind the panes (see
[Settings](settings.md#settings)): Swirling Lights, a drifting colony simulation; Galaxy, a
slowly turning swirl of stars; Matrix; Wave, a large version of the dashboard's Wave that
follows your machine's load; Image and Slideshow, which show your own pictures; or None.
The drawn backgrounds start still; Ctrl+Shift+A, or **Animate** in Settings, sets Swirling Lights,
Galaxy, Matrix, or Wave moving, and pauses it again. It does nothing on Image or Slideshow.
Ctrl+Shift+B cycles
the background's brightness through full, three quarters, half, and a quarter, and saves the choice as
Brightness in the Settings tab; the blur stays as set there.

Two optional effects, both off until you turn them on under Appearance in Settings. **Agent
glow** makes a terminal glow softly while an AI agent is working in it. **Border lights** send
small lights around each pane's border, more of them on larger panes; when a pane needs you, only
that pane keeps its lights. Border light speed and density sliders appear under the toggle while
it is on. Both effects follow the accent color.

## Help, settings, and shortcuts

One dialog holds six tabs: **Help**, **Settings**, **Accounts**, **Shortcuts**, **CLI**, and
**About**. F1 or the dashboard's **?** opens it on Help, and Ctrl+, or **⚙** opens it on Settings.
The command palette lists all six, and Accounts, Shortcuts, CLI, and About can be given keys of
their own. Ctrl+Tab and
Ctrl+Shift+Tab (or Ctrl+PageDown and Ctrl+PageUp) move between tabs, pressing a tab's own key
again closes the dialog, and Escape or a click outside closes it too. Up, Down, Page Up, and Page
Down scroll the tab you're on, except in a dropdown, a number field, a slider, or a list, which use
those keys themselves.

- **Help** is a short tour of the main features with your current keys, a **Take the tour**
  button that walks you through the main keys one at a time, and a Setup list that
  checks Git Bash (Git on macOS, where Install opens Apple's Command Line Tools installer, and on
  Linux, where Copy command copies your distribution's install command to run yourself), each shell's [current-folder lines](setup.md#new-panes-in-the-current-folder),
  the hooks of each coding agent that has run here, and, once Claude Code has run here, the
  [Claude Code skill](setup.md#telling-an-agent-about-bb) that teaches it `bb`. Anything missing has an Install button, and **Run setup** reopens the
  setup wizard.
- **Settings** edits every setting (see [Settings](settings.md)); type in its filter to narrow the
  list. The window behind it stays undimmed, so color and brightness changes show as they will look.
- **Accounts** has a card for each code host the Ship pane reads: GitHub (and each GitHub
  Enterprise Server host you use), GitLab (and each self-managed host), Bitbucket, and Azure
  DevOps. Hosts found on this machine come first, and the rest fold under **More hosts (N)**. A
  card shows status, never a token. The GitHub and GitLab cards show whether the CLI is installed
  and who is signed in, with buttons to install it, sign in (in a new terminal pane), switch the
  active GitHub account, and sign out; the Bitbucket and Azure DevOps cards add, replace, and remove
  stored tokens and help you make one. **Test** asks the host who a credential belongs to. The tab
  refreshes when you return to the window. Open it from the Ship pane's **Accounts** button, a Ship
  notice, or the palette's "Manage code host accounts". See [Code hosts](setup.md#code-hosts), and
  [Tokens on Linux](setup.md#tokens-on-linux) for where tokens are kept there.
- **Shortcuts** lists every key and is where keys are changed (see [Settings](settings.md)).
- **CLI** lists the `bb` commands below, with examples to copy.
- **About** shows the version, **Check for updates**, and links to the release notes and docs.
  On Linux the `.deb`, `.rpm`, and Arch package update themselves, asking for your password to
  install the new package; the AppImage replaces its own file, which needs no password but does
  need a folder you can write to.
  If an update fails to install, the banner says why, the running version stays as it was, and
  **Try again** or **Download** finishes the job.

### Tips

Each launch after the first shows a tip in the bottom right: a key or feature worth knowing, with
your current keys. The arrows on the card step through the rest, × closes it for now, and
**Don't show tips at launch** turns them off (**Show a tip at launch** in Settings turns them back
on). The card never takes focus, so you can keep typing, and it fades away after 30 seconds unless
the pointer is over it. The next launch picks up after the last tip you saw. **Show a tip** in the
command palette shows one any time; it has no default key, so bind the `showTip` action in the
Shortcuts tab to give it one.

## Pane CLI

`bb` is a small console program that lets a shell in a pane drive Bashboard. The app dialog's
CLI tab lists the same commands, with examples to copy, and `bb help <command>` (or `bb <command>
--help`) prints one command's usage, details, and examples in the shell. A command that opens a pane splits the
pane that ran it, in that pane's tab, and focus moves to the new pane. `bb open` and `bb git`
first look for a Files or Git pane for the same repo in that tab and, when there is one, show the
folder in it or focus it instead. `bb ship`, `bb ports`, and `bb containers` (and their `bb ship
pr` and `bb containers logs` forms) work as the palette's Open the Ship, Ports, and Containers tab
entries do: they show the existing pane wherever it is, or open a tab of their own (`bb ship` on
the current folder's repo), so `--collapsed` does not apply to them. `bb edit` opens a pane only
when your editor is Vim or Neovim. `bb panes`, `bb term read`, and `bb term send` open nothing.

| Command                       | What it does                                                                  |
| ----------------------------- | ----------------------------------------------------------------------------- |
| `bb open <path>[:<line>\|:<start>-<end>]` | Shows a folder in a Files pane, or a file's folder with the file selected, marking the line or lines |
| `bb edit <path>[:<line>]`     | Opens the file or folder in your preferred editor, at the line when given     |
| `bb git`                      | Opens the Git pane for the current folder's repo                              |
| `bb git log <path>`           | Shows one file's history (renames followed) in the Git pane's commit list     |
| `bb git show <hash>`          | Selects a commit in the Git pane and shows its diff                           |
| `bb search [<query>]`         | Opens a Search pane for the current folder's repo, with the query filled in   |
| `bb scratch [<text>] [--to <pad> \| --new] [--title <name>]` | Writes the text, or the piped standard input, into an empty scratch pad or a new one, or appends to the pad `--to` names; `--title` names it |
| `bb term [<folder>] [-- <command>]` | Opens a terminal in the current folder or `<folder>`, and runs the command when given |
| `bb term read <pane> [--lines n]` | Prints the last lines (200 by default, up to 2000) of a terminal's output |
| `bb term send <pane> <text...> \| - [--no-enter]` | Types text into a terminal and presses Enter, or only types with `--no-enter`; `-` reads standard input |
| `bb panes [--json]`           | Lists the open panes: id, kind, name or title, folder, command, ports, and flags |
| `bb ship`                     | Shows the current folder's repo in the Ship pane, or the Overview outside a repo |
| `bb ship pr <n>`              | Selects pull request `n` on the Ship pane's Pull requests tab and prints its title |
| `bb ports`                    | Shows the Ports pane                                                          |
| `bb containers`               | Shows the Containers pane                                                     |
| `bb containers logs <container>` | Opens and follows one container's logs in the Containers pane              |
| `bb media <play-pause\|next\|previous>` | Plays or pauses Spotify or whatever app is playing, or skips a track (Windows and Linux) |
| `bb browse [<url or file>]`   | Opens a Local Browser pane at a localhost address or an `.html` file, or on its start page |
| `bb browse [<url or file>] --shot [--pane <pane>]` | Saves a picture of a Local Browser pane's page and prints its path (Windows) |
| `bb auth bitbucket [--clear]` | Stores a Bitbucket API token for the Ship pane, or removes it with `--clear` (the Accounts tab does the same) |
| `bb auth azure-devops <org> [--clear]` | Stores an Azure DevOps personal access token for one organization, or removes it with `--clear` (the Accounts tab does the same) |
| `bb ci [status] [--branch B] [--json]` | Prints the current branch's CI runs (status, name, duration, link) and its pull request |
| `bb ci wait [--branch B] [--interval SECS] [--timeout DUR] [--json]` | Waits for CI on the branch's latest commit; exits 0 passed, 1 failed, 2 gave up |
| `bb ci log [--run ID] [--job ID]` | Prints why the newest failed run (or `--run`) failed, or a whole job log with `--job` (which needs `--run`) |
| `bb ci rerun [--failed] [--run ID]` | Re-runs a run, or only its failed jobs; needs `ship.cliWrites` |
| `bb ci cancel [--run ID]`     | Cancels a run; needs `ship.cliWrites`                                         |
| `bb worktree new <branch> [--from <ref>] [--agent <id>] [--prompt <text>]` | Creates a worktree on a new branch, copies `.worktreeinclude` files, and opens a terminal in it, running `.bashboard/setup.sh` after you approve it |
| `bb db add [--name n] [--tag dev\|test\|prod] [--engine postgres\|sqlserver\|mysql] [--save-password] [--no-wait]` | Reads a connection string from standard input and opens the connection dialog filled in (or, with `--host`, `--port`, `--database`, `--user`, or `--path`, builds it from those, with `--password-stdin` for the password); prints the saved name and id, or exits 1 when you cancel |
| `bb db import [path] [--list] [--no-wait]` | Offers the connection strings found in the repo's config files in the Import from repo list; `--list` prints them instead, never a password |
| `bb db list`                  | Lists the connections that allow agents: name, id, engine, and tag            |
| `bb db query <connection> "<sql>" [--format json\|csv\|md] [--limit n]` | Runs read-only SQL on a connection that allows agents, by name, id, or keywords, and prints the result (Markdown by default) |
| `bb db open <connection> ["<sql>"] [--run]` | Opens a Database pane on a saved connection with the SQL in its editor; `--run` runs it there (reads only) |
| `bb pr size [--json]`         | Prints how many lines and files the branch changes, against the size limit; exits 0 at or under it, 1 over it |
| `bb skill install`            | Installs a Claude Code skill that teaches agents these commands               |
| `bb help [<command>]`         | Lists the commands (`bb`, `bb -h`, and `bb --help` do the same), or explains one |

Add `--collapsed` anywhere in a command to open the pane collapsed, or `--tab` (`-t`) to open
it as the only pane of a new tab. With `--tab`, `bb open` and `bb git` always open a new pane.
The two cannot be combined. A `--` ends the options: every word after it is an argument, so
`bb search -- --tab` searches for `--tab`. Relative paths resolve against the folder `bb` runs
in, and `open`, `edit`, and `term` need the path to exist. `bb edit
src/main.ts:40` splits a trailing `:<digits>` off as the line number, which must be 1 or more.
`bb git` reports "not a git repository" outside a repo, while `bb search` outside a repo searches
the current folder. `bb scratch` uses its arguments as the text when it has any and otherwise
reads standard input, up to 1 MiB.

`bb browse` takes a bare port (`bb browse 5173`), `:port`, `host:port/path`, or a full `http` or
`https` URL on `localhost` or `127.0.0.1`, or the path to an `.html` or `.htm` file (`bb browse
report.html`, `bb browse C:\reports\q3.html`), and refuses any other address. A relative file path
resolves against the folder the shell is in, as the path arguments above do. With no address it opens
the start page. `--tab` and `--collapsed` work as for the other pane commands. On macOS and Linux
there is no Local Browser: `bb browse` opens a `localhost` address in your system browser and
refuses an `.html` file.

`bb term` opens a terminal with your default shell profile. The words after `--` are typed into
it as one line followed by Enter, the way you would type them, so they follow that shell's
syntax and the shell stays open after the command ends. `bb term --tab -- pnpm dev` gives a dev
server a tab of its own.

`bb open src/main.ts:40` and `bb open src/main.ts:40-60` mark that line or those lines in the Files
preview of a code file and scroll to them. A range past the end of the file stops at its last
line, a range that ends before it starts or begins at 0 is refused, and so is a range on a folder.
A file that is not in the Files listing, such as a hidden one, shows a toast.

`bb git log <path>` shows the history of one file in the Git pane's commit list, following renames,
with a chip to bring back the full log. `bb git show <hash>` takes 4 to 40 hex digits, selects that
commit, and shows its diff, loading further back (up to 5000 commits) when it is not among the
recent ones. Problems show as a toast in the Git pane.

`bb ship pr 123` (or `#123`) selects that pull request on the Pull requests tab of the repo's Ship
pane, widening the list to closed and merged pull requests and every branch when it is not among the
open ones, and prints `#123 <title>`. The list holds a repo's 50 most recently updated pull requests,
so an older number prints "bb: #123 is not in the 50 most recent pull requests." and exits 1.
`bb containers logs <container>` opens and follows that container's logs in the Containers pane
and prints "Showing the logs of <name>". The container is an id or a unique start of one (4 or more
hex digits), a name, or keywords from its name, Compose service and project, image, or published
port; when several match, the command lists them, running ones first.

`bb scratch` with no target writes into an empty, expanded scratch pad in the current tab (the
focused one first) and otherwise opens a new pad. `--new` always opens a new pad, as `--tab` and
`--collapsed` do. `--to <pad>` appends to an existing pad at the end, after a blank line, without
moving your cursor or selection, so it never disturbs a prompt you are typing; the pad is an id, a
name, or keywords, and `--to` cannot be combined with `--new`, `--tab`, or `--collapsed`.
`--title <name>` names the pad, and with `--to` and no text it only renames it. The command prints
"Wrote to <title> (<id>)", "Opened <title> (<id>)", or "Using <title> (<id>)".

`bb panes` prints one line per open pane: its id (`p1` for a terminal, `v3` for any other kind), kind,
name or title, folder, running command, listening ports, and flags. The flags are `opened-by-bb`,
`agents-allowed` (a terminal you opened to agents, see [Letting agents read and type into a
terminal](#letting-agents-read-and-type-into-a-terminal)), `agent` (a coding agent session runs
there), `focused`, `collapsed`, and `you` for the pane that ran the command. `--json` prints the
same as JSON. Anywhere `bb` takes a pane, it takes its id, its name (see [Naming
panes](#naming-panes)), or keywords from its name, title, folder, running command, a listening port
(`3000` or `:3000`), or its kind (`terminal`, `git`, `browser`); a pane in the current tab wins a
tie, then the focused pane, and otherwise the command lists the matches. An error never repeats
what you passed.

`bb term read <pane>` prints the last 200 lines of that terminal's output, or `--lines n` (also `-n
n`) for 1 to 2000, with escape sequences removed and redraws applied, such as progress bars and a
PowerShell prompt repainting the line you type. `bb term send <pane> <text...>` types the words, joined with spaces, into the terminal and
presses Enter; `--no-enter` types without pressing it, `-` reads the text from standard input (one
trailing newline dropped), and `--` ends the options. Both work freely on a terminal a `bb` command
opened. Any other terminal needs you to tick **Let agents read and type here** in its title strip's
menu first, and `bb term send` is refused into a terminal that runs a coding agent session even
then. A pane cannot read or send to itself. For a folder literally named `read` or `send`, write
`bb term ./read`.

`bb browse <url> --shot` opens a Local Browser pane at the address, waits for the page to load (up
to about 20 seconds), saves a PNG of the pane's page under `%TEMP%\bashboard\screenshots` (files
older than a day are deleted), and prints the path, so an agent can look at what a dev server
serves. Without an address, `bb browse --shot` captures the pane `--pane` names, or the newest
Local Browser pane. The pane has to be on screen, so a collapsed pane or one in another tab is
refused with "the pane is not on screen; show it and try again", and anything drawn over the pane,
such as a dialog or the command palette, shows in the picture. A page still loading when the time
is up is captured as it stands, with a note on standard error. `--collapsed` does not combine with
`--shot`, nor does `--pane` with an address or `--tab` without one. Windows only.

`bb ci` reads the CI of the repo of the folder you are in, on any host the Ship pane supports,
with the Ship pane's sign-in. `--branch` and `--json` work on every `bb ci` command, and
`--flag=value` works too. `bb ci wait` polls until CI on the latest commit settles, then exits 0
when it passed (or the pull request merged), 1 when a run failed or was canceled, and 2 when it gave
up or the command itself failed, so 1 always means CI failed. `bb ci log` prints the same failure
report as Fix with agent. `bb ci rerun` and `bb ci cancel` do nothing until you turn on
`ship.cliWrites` in [Settings](settings.md#settings), since pipelines may deploy. The CLI tab gives
every option and rule. `bb skill install` writes a Claude Code skill that teaches agents these
commands (see [Telling an agent about `bb`](setup.md#telling-an-agent-about-bb)).

`bb pr size` counts the lines and files the current worktree changes against the merge base with
its comparison ref, the same count as the size badge: committed, staged, unstaged, and untracked
work, without tests, lockfiles, and generated files. It prints one line, such as "512 lines in 14
files against origin/main (threshold 400; tests, lockfiles, and generated files excluded: 210 lines
in 6 files)", or the whole
answer with `--json`. It exits 0 when the count is at or under `git.branchSizeThreshold`, when
that setting is 0, or when there is no comparison ref, and 1 when the count is over it. Any error,
including running outside a pane or outside a git repo, exits 2, so that 1 always means too big.
The skill from `bb skill install` tells Claude Code to run it before committing and, when it is
over, to propose splitting the work.

`bb worktree new <branch>` prints its plan before changing anything, such as "Branching
feat/login from origin/main (a1b2c3d)", then the created path, each path copied from
`.worktreeinclude`, any warnings, and whether setup runs or waits for your approval. `--prompt`
needs `--agent`. See [New worktree](#new-worktree) for the rest.

`bb db add` and `bb db import` hand a connection to the Database pane (see [Connections from a repo
and from agents](#connections-from-a-repo-and-from-agents)). A connection string or password is
read from standard input, never an argument, so it stays out of the process list and your shell
history: `echo "$DATABASE_URL" | bb db add --name orders --tag dev`, or `printf %s "$PGPASSWORD" |
bb db add --host localhost --database app --user me --password-stdin`. With field flags and no
`--engine`, the connection is PostgreSQL and the dialog says the engine was guessed; `--path` makes
a SQLite connection. A keyword string both drivers could read is taken as the `--engine` you give,
and `--engine mysql` is the only way to read a MySQL one (`Server=db;Uid=me;Pwd=...`). Both commands wait until you save or cancel in the dialog (12 minutes at
most), print `Saved <name> (<id>)` or exit 1 with "cancelled", and return at once with
`--no-wait`. `bb db import` outside a git repo scans the folder itself, and says "No candidates
found" with `--list` or when there is nothing to offer. `bb db query` prints the result text and,
when it stopped at the row limit, a note on standard error; if the database returned an error, the
error is the output and the exit code is 1. Put `--` before SQL that starts with a dash. `bb db
open` prints `Opened <name> (<id>, tag <tag>) in a Database pane` and returns at once; the
connection words work as **Showing you the data** under [Database pane](#database-pane) describes,
and a tie prints the matches.

`bb auth bitbucket` and `bb auth azure-devops <org>` never talk to Bashboard, so they work in any
terminal. They ask for the token with the input hidden (or read it from standard input) and save it
where the Accounts tab's **Add token** does, without opening a pane; `--clear` removes it. Each
Azure DevOps organization has its own token.

On Linux with no keyring running, they use the credentials file only after you allowed it from the
Accounts tab, and otherwise say to start a keyring or save a token there once. See Code hosts for
[Bitbucket](setup.md#bitbucket-cloud) and [Azure DevOps](setup.md#azure-devops).

```sh
bb open docs
bb open src/main.ts:40-60
bb edit src/main.ts:40
git diff | bb scratch
bb scratch --to "notes" --title "Notes" "found the bug in parser.ts"
bb panes
bb term read api --lines 50
bb term send "dev server" "pnpm test"
bb git log src/main.ts
bb git show a1b2c3d
bb ship pr 123
bb containers logs db
bb browse localhost:5173 --shot
bb search TODO
bb git --collapsed
bb term -- pnpm test --watch
bb worktree new feat/login
bb worktree new fix-typo --from HEAD
bb worktree new spike --agent claude --prompt "try the new parser"
echo "$DATABASE_URL" | bb db add --name orders --tag dev
bb db import --list
bb db query orders "select count(*) from orders" --format json
bb db open test "select * from widgets" --run
```

`bb` works in every pane's shell because Bashboard puts its own folder first on the pane's
`PATH`. `bb help`, `bb auth`, and `bb skill install` work anywhere; outside a Bashboard pane every
other command fails with `bb: only works inside a Bashboard pane`. Success exits 0 and
prints nothing except the reporting commands' output; any error, such as a missing path, an unknown
option, or an app that cannot be reached, prints `bb: ...` to standard error and exits 1, except
`bb ci wait` and `bb pr size`, which use 2 for errors (see above).

## Keys on macOS

On macOS the shell never sees Cmd, so Bashboard puts its keys there and leaves Ctrl and Option
to the shell: Ctrl+C interrupts, Ctrl+W deletes a word, and Option+B and Option+F move by word.
The splits and pane keys follow iTerm2.

| Action | Windows | macOS |
| --- | --- | --- |
| Copy, paste | Ctrl+C, Ctrl+V | Cmd+C, Cmd+V |
| Split right, split down | Ctrl+Shift+Right, Ctrl+Shift+Down | Cmd+D, Cmd+Shift+D |
| Split left, split up | Ctrl+Shift+Left, Ctrl+Shift+Up | None by default; bind them in Shortcuts |
| Split auto, split with a chosen shell | Alt+Shift+D, Alt+Shift+T | Cmd+Option+D, Cmd+Option+T |
| Open the focused pane's pin menu | Alt+Shift+P | Cmd+Option+P |
| Close pane | Ctrl+W | Cmd+W |
| Move focus | Alt+Arrow | Cmd+Option+Arrow |
| Next pane, previous pane | Ctrl+Alt+Right, Ctrl+Alt+Left | Cmd+], Cmd+[ |
| Resize pane | Alt+Shift+Arrow | Cmd+Ctrl+Arrow |
| Zoom pane | Ctrl+Shift+Z | Cmd+Shift+Enter |
| New tab, close tab | Ctrl+Shift+T, Ctrl+Shift+W | Cmd+T, Cmd+Shift+W |
| Next tab, previous tab | Ctrl+Tab, Ctrl+Shift+Tab | Cmd+Shift+], Cmd+Shift+[ (Ctrl+Tab works too) |
| Go to tab 1 to 8, last tab | Ctrl+Alt+1 to 8, Ctrl+Alt+9 | Cmd+1 to 8, Cmd+9 |
| Find | Ctrl+Shift+F | Cmd+F |
| Go to line | Ctrl+G | Cmd+L |
| Toggle the dashboard | Ctrl+Shift+D | Cmd+B |
| Settings | Ctrl+, | Cmd+, |
| Full screen | F11 | Cmd+Ctrl+F |
| Text size | Ctrl+=, Ctrl+-, Ctrl+0 | Cmd+=, Cmd+-, Cmd+0 |
| Save in the text editor | Ctrl+S | Cmd+S |
| Commit, send a scratch pad or a preview's lines, open a favorite collapsed | Ctrl+Enter | Cmd+Enter |
| Send a preview's lines with their text | Ctrl+Shift+Enter | Cmd+Option+Enter |
| Open a link, toggle a Files row | Ctrl+click | Cmd+click |

Every other Ctrl+Shift key in this guide is Cmd+Shift on macOS: Cmd+Shift+P for the palette,
Cmd+Shift+N for the next thing that needs you, Cmd+Shift+E, G, H, and X for Files, Git,
Search, and the editor, and so on. Cmd+Q quits, saving the workspace first.
