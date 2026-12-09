// Startup tips (docs/design/app.md section 4.34): the list, which of them this machine can show,
// and which comes next. No DOM.
import { tourParagraph, type TourPart } from './helpTour';
import type { Direction, KeybindingEntry } from './keymap';
import { chordHint } from './paletteModel';
import { platformOs, primaryName, supports, type Feature, type Os } from './platform';

export interface Tip {
  /** Saved as `lastTip`, so it must stay the same when tips are added, removed, or reordered. */
  id: string;
  /**
   * `{action}` and `{action:direction}` stand for the live keys, as in the Help tab's tour; a tip
   * naming an action with no key is left out. "Mod" is Cmd on macOS and Ctrl elsewhere.
   */
  text: string;
  /** Left out on an OS without this feature. */
  feature?: Feature;
}

export const TIPS: readonly Tip[] = [
  {
    id: 'dashboard-columns',
    text: "Drag the dashboard's inner edge to widen it. Past 600 px it splits into two columns, each scrolling on its own, and you can drag sections between them.",
  },
  {
    id: 'next-attention',
    text: '{nextAttention} jumps to the next thing that needs you, across every tab: waiting terminals first, then failures, then finished work. Press it again to keep walking the list.',
  },
  {
    id: 'zoom-pane',
    text: '{togglePaneZoom} zooms the focused pane to fill its tab. {focusNextPane} and {focusPrevPane} step through the tab\'s other panes and keep it zoomed.',
  },
  {
    id: 'collapse-pane',
    text: '{collapsePane} collapses a pane into its dashboard card, and the terminal keeps running. Click the card to bring it back.',
  },
  {
    id: 'launch-letters',
    text: '{openLaunch} opens every kind of pane from the keyboard. Press a letter: T Terminal, F Files, G Git, S Search, D Database, P Scratch, and more.',
  },
  {
    id: 'kind-menu',
    text: "{openKindMenu} turns the focused pane into another kind in place. Type the same letter Launch shows, such as F for Files.",
  },
  {
    id: 'palette-actions',
    text: '{openPalette} searches panes, tabs, favorites, layouts, and pins. Start with > to list only actions, including the ones with no key.',
  },
  {
    id: 'scratch-send',
    text: "A scratch pad ({newScratch}) is a place to draft a long prompt. Mod+Enter pastes it into the tab's last terminal without pressing Enter, so you can review it there.",
  },
  {
    id: 'scratch-save',
    text: "A scratch pad's Save as writes it to a file and turns the pad into a Files pane on that file, so a draft can become a real document.",
  },
  {
    id: 'multiline-prompt',
    text: 'Shift+Enter sends a newline without submitting, for multi-line prompts in Claude Code.',
  },
  {
    id: 'paste-image',
    text: 'With no text on the clipboard, {paste} goes to the shell, so Claude Code can paste an image.',
  },
  {
    id: 'drag-paths',
    text: 'Drag files onto a terminal, from your file manager or a Files, Search, or Git pane, to paste their paths quoted for the shell. Paths inside the repo come out relative.',
  },
  {
    id: 'dock-panes',
    text: "Drag a pane by its title strip onto another pane's edge to dock it there, or onto its center to swap the two.",
  },
  {
    id: 'new-tab',
    text: "Right-click a pane's title strip and choose Move to new tab, or drag the pane onto the tab strip past the last tab, to give it a tab of its own.",
  },
  {
    id: 'move-to-tab',
    text: "To move a pane to another tab without leaving this one, drag its title strip or card onto that tab's group in the dashboard's Panes section.",
  },
  {
    id: 'split-auto',
    text: "{splitAuto} splits the focused pane along its longer side, and {splitWithProfile} asks which shell the new pane runs.",
  },
  {
    id: 'resize-pane',
    text: "{resizePane:left} moves the focused pane's border, and the other arrows work the same way.",
  },
  {
    id: 'tab-keys',
    text: '{nextTab} and {prevTab} move between tabs, and {switchToLastTab} jumps to the last one. Double-click a tab to rename it.',
  },
  {
    id: 'pane-names',
    text: "Double-click a pane's title to give it a name, such as api or web. An agent can then find it by that name with bb panes, and the dashboard shows it too. Clear the name to get the automatic title back.",
  },
  {
    id: 'favorites',
    text: "{openFavorite} opens a favorite folder as a split, or collapsed with Mod+Enter. Its + Add makes the focused terminal's folder a favorite.",
  },
  {
    id: 'layouts',
    text: "{openLayout} saves the active tab's panes as a named layout, and opens one again later in a new tab.",
  },
  {
    id: 'command-pins',
    text: "Command pins keep commands you run often, like a dev server. Add one with the + on the dashboard's Pins heading; clicking it types the command without pressing Enter.",
  },
  {
    id: 'global-pins',
    text: "Set a command pin's Scope to Everywhere and it lists for every folder, which suits commands like git fetch --prune.",
  },
  {
    id: 'pin-menu-key',
    text: "{openPinMenu} drops the focused terminal's pin menu, so you can run a command pin without reaching for the mouse.",
  },
  {
    id: 'dashboard-sections',
    text: "Right-click an empty spot on the dashboard, or a section's header, to choose its sections. Clock, System, Wave, and Branch are off until you turn them on.",
  },
  {
    id: 'element-menus',
    text: 'Right-click the dashboard clock to show just the time or just the binary dots, or the System section to turn its CPU, Memory, Network, and Disk rows on or off.',
  },
  {
    id: 'media-menu',
    text: "Right-click the dashboard's Media section to hide the album art, the title, or the artist. It appears while an app is playing media.",
    feature: 'media',
  },
  {
    id: 'dashboard-keyboard',
    text: '{focusDashboard} moves focus into the dashboard, where the arrow keys move between rows and Enter clicks one. {focusDashboard} or Escape goes back.',
  },
  {
    id: 'agent-filter',
    text: "The sparkle button on the dashboard's Panes header shows only the terminals running an agent. Each card's context bar turns amber at 80% full and red at 90%.",
  },
  {
    id: 'needs-you',
    text: "The dashboard's Needs you list gathers waiting terminals, failed builds, pull requests to review, and usage limits near their end. Click a row to go to it.",
  },
  {
    id: 'usage-limits',
    text: "Once an agent's 5-hour or weekly usage limit passes 80%, it joins Needs you. Right-click a usage or Ship row there and choose Hide until it changes to put it away.",
  },
  {
    id: 'command-done',
    text: 'A long shell command that finishes while you look elsewhere marks its terminal done, or failed when it exits nonzero. It needs the shell lines from the setup guide.',
  },
  {
    id: 'git-pane',
    text: "{openGit} opens a Git pane for the focused pane's repo: stage, commit, push, and manage branches and worktrees.",
  },
  {
    id: 'branch-switcher',
    text: "In a Git pane, click the branch name to switch branches. Type to filter, and a name that doesn't exist yet creates that branch.",
  },
  {
    id: 'undo-commit',
    text: 'In a Git pane, select the newest commit for Undo commit. Its changes are staged again and its message goes back into the commit box.',
  },
  {
    id: 'push-up-to-here',
    text: 'In a Git pane, right-click an older unpushed commit and choose Push up to here to push it and the ones before it, keeping newer commits local.',
  },
  {
    id: 'clean-up-gone',
    text: "Clean up N gone, in a Git pane's Branches tab, deletes every branch whose remote branch was deleted, usually after its pull request merged. A toast offers Restore.",
  },
  {
    id: 'branch-size',
    text: 'An amber line count beside a branch means it has grown past the size limit. Hover it to see what was counted and what was left out.',
  },
  {
    id: 'new-worktree',
    text: "New worktree... in the command palette creates a worktree for a task, runs the repo's setup script, and can start an agent there with a prompt.",
  },
  {
    id: 'worktree-include',
    text: 'List gitignored files such as .env or node_modules in a .worktreeinclude file at the repo root, and New worktree copies them in. BB_WORKTREE_INDEX in the setup script gives each worktree its own ports.',
  },
  {
    id: 'search-selection',
    text: "Select one line in a terminal, then press {openSearch}: the selection becomes the code search's query.",
  },
  {
    id: 'send-lines',
    text: "Select lines in a Files or Search preview and press {send}: the terminal gets the file and line numbers, ready for a question to Claude Code.",
  },
  {
    id: 'search-edit',
    text: "A Search pane's preview is an editor. Fix a match in place, and the search runs again when you leave the preview.",
  },
  {
    id: 'go-to-line',
    text: 'In a code preview, {goToLine} jumps to a line, and takes line:column as compilers print it.',
  },
  {
    id: 'files-clipboard',
    text: 'In a Files pane, typing filters the list, F2 renames, and Mod+C and Mod+V copy files, even to and from your file manager.',
  },
  {
    id: 'files-move',
    text: 'Drag files onto a folder row in a Files pane to move them there, such as a finished plan into done/. Options > Tree view shows the folders as an expandable tree.',
  },
  {
    id: 'find',
    text: "{find} searches the focused terminal's scrollback. Enter and Shift+Enter step through the matches.",
  },
  {
    id: 'localhost-links',
    text: 'Mod+click a localhost link in terminal output to open it in a Local Browser pane beside the terminal, with its Console and Network panels.',
    feature: 'localBrowser',
  },
  {
    id: 'local-browser',
    text: "A Local Browser pane's address bar takes a bare port such as 5173, and its device menu shows the page at phone or tablet size. bb browse opens one, for a local .html file too.",
    feature: 'localBrowser',
  },
  {
    id: 'ports',
    text: "The dashboard's Ports section lists the dev servers listening on your machine and the pane that started each. Right-click one to open it or stop it.",
  },
  {
    id: 'containers',
    text: "Right-click a project in the dashboard's Containers section to start or stop all of it. In the Containers pane, Shell opens a terminal inside a running container.",
  },
  {
    id: 'database',
    text: 'A Database pane runs SQL against PostgreSQL, SQL Server, MySQL, MariaDB, or SQLite beside your terminals. Open one from Launch ({openLaunch}, then D).',
  },
  {
    id: 'database-import',
    text: 'In a Database pane, Import from repo finds the connection strings in appsettings.json, user secrets, and .env files. Tag a connection prod and its pane gets a red band.',
  },
  {
    id: 'database-history',
    text: "A Database pane's History button lists the queries run on its connection, yours and your agents' (marked agent), so you can find one and run it again.",
  },
  {
    id: 'database-rows',
    text: 'In a Database result, Filter rows narrows the fetched rows as you type, and Shift+Enter on a cell shows its whole row, one column per line.',
  },
  {
    id: 'database-agents',
    text: "A Database pane's Export copies rows as Markdown, ready for an agent's prompt. Tick Allow agents to query on a connection, and agents can read it with bb db query without seeing its password.",
  },
  {
    id: 'database-open',
    text: 'Ask an agent to show you a table, such as "the widgets table in test", and it can open a Database pane that runs the query with bb db open, on any saved connection. The rows show in your pane, never in the agent\'s conversation.',
  },
  {
    id: 'ship',
    text: "A Ship pane shows your repos' CI runs and pull requests. Pin repos to its Overview, and their failures and review requests join Needs you.",
  },
  {
    id: 'fix-with-agent',
    text: "Right-click a failed run in a Ship pane and choose Fix with agent: its failed jobs and log lines are typed into an agent terminal in the repo, without pressing Enter. A container's logs have the same button.",
  },
  {
    id: 'ci-on-card',
    text: "After a push, the branch's CI run shows as a chip on the terminal's dashboard card, and a failed run marks the terminal failed. It needs a code host account signed in.",
  },
  {
    id: 'sessions',
    text: "The clock button on a terminal's title strip lists your past Claude Code, Codex, and Copilot sessions, and resumes one with a click.",
  },
  {
    id: 'resume',
    text: "On relaunch, Bashboard reopens your tabs and types each agent's resume command, so sessions pick up where they left off.",
  },
  {
    id: 'local-models',
    text: 'While Ollama runs, {openLaunch} lists entries such as Claude Code on a local model, which start the agent against one of your Ollama models.',
  },
  {
    id: 'background',
    text: "{cycleScrim} cycles the background's brightness, and {toggleBackdrop} starts or pauses its animation. Background in Settings offers Galaxy, Matrix, Wave, your own pictures, and more.",
  },
  {
    id: 'background-tabs',
    text: 'Turn on Show other tabs in background in Settings, and your other tabs drift behind the active one as live clusters of their panes.',
  },
  {
    id: 'text-size',
    text: "{increaseFontSize} and {decreaseFontSize} change the text size of every terminal and pane, and a pane's own − and + buttons adjust from there. Interface size in Settings sizes the buttons, bars, and titles.",
  },
  {
    id: 'agent-glow',
    text: "Agent glow, under Appearance in Settings, makes a terminal glow softly while an agent works in it, and Border lights send small lights around each pane's border.",
  },
  {
    id: 'cloud-chip',
    text: "Turn on Cloud context chips in Settings to show each terminal's AWS profile and region on its title strip, in red for a production profile.",
  },
  {
    id: 'take-tour',
    text: 'Take the tour, in the Help tab ({showHelp}), walks through the main keys one at a time.',
  },
  {
    id: 'rebind',
    text: 'Every key can be changed in the Shortcuts tab ({showHelp}, then Shortcuts), and actions without a key can be given one there.',
  },
  {
    id: 'bb-cli',
    text: "The bb command lets a shell, or an agent working in one, drive Bashboard: open panes beside it, show a local page, follow CI, and more. The CLI tab ({showHelp}, then CLI) lists every command with examples, and Help's Setup list installs a skill that teaches Claude Code to use bb.",
  },
  {
    id: 'agent-reads-terminal',
    text: "To let an agent read your dev server's output, right-click the terminal's title strip and tick Let agents read and type here. It can then run bb term read on that pane by name to see why a build failed. Terminals an agent opened itself are always open to it.",
  },
  {
    id: 'remote-new-session',
    text: "With Claude Code's Remote Control on for every session, you can start a new session from your phone: ask a remote session to run bb term -- claude, and the new terminal shows up in the Claude app, ready to drive.",
  },
];

const TOKEN = /\{(\w+)(?::(\w+))?\}/g;

/** Every action a tip names, with its direction when it has one. */
export function tipActions(tip: Tip): { action: string; direction?: Direction }[] {
  return [...tip.text.matchAll(TOKEN)].map((m) => ({ action: m[1], direction: m[2] as Direction | undefined }));
}

function showable(tip: Tip, entries: KeybindingEntry[], os: Os): boolean {
  if (tip.feature && !supports(tip.feature, os)) return false;
  return tipActions(tip).every((a) => chordHint(entries, a.action, a.direction) !== undefined);
}

/** The tips this machine can show: the OS has each one's feature and every action it names has a key. */
export function availableTips(entries: KeybindingEntry[], os: Os = platformOs()): Tip[] {
  return TIPS.filter((t) => showable(t, entries, os));
}

/**
 * The index in `tips` of the tip after `lastId` in TIPS order, wrapping. A `lastId` that is no
 * longer available still places the next one; an unknown or absent one starts at the first.
 */
export function nextTipIndex(tips: readonly Tip[], lastId: string | null): number {
  const from = TIPS.findIndex((t) => t.id === lastId);
  if (from < 0) return 0;
  for (let step = 1; step <= TIPS.length; step++) {
    const id = TIPS[(from + step) % TIPS.length].id;
    const i = tips.findIndex((t) => t.id === id);
    if (i >= 0) return i;
  }
  return 0;
}

/** A tip's text as parts, with its actions' live keys and Mod named for the OS. */
export function tipParts(tip: Tip, entries: KeybindingEntry[], os: Os = platformOs()): TourPart[] {
  return tourParagraph(tip.text.split('Mod+').join(`${primaryName(os)}+`), entries);
}
