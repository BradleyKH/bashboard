import { invoke } from '@tauri-apps/api/core';
import { applyAccent } from './accent';
import { applyTextScale, applyUiScale } from './uiScale';
import { applyScheme, resolveScheme } from './code/schemes';
import { applyContentText, contentTextColor } from './contentText';
import { nextAgent, nextInWalk, type WalkPosition } from './attentionQueue';
import type { PaneCardInput } from './dashboardModel';
import { FilesPane } from './filesPane';
import { pinTarget, type FilesRequest } from './filesRouting';
import { applyDock, expandInto, focusAfterRemoval, type DockTarget, type DragSource } from './docking';
import { FindBar } from './findBar';
import type { AgentTerminal } from './fixWithAgentModel';
import type { ShipTab } from './shipModel';
import type { ProviderKind } from './forgeApi';
import { GitPane } from './gitPane';
import type { ContainersPane } from './containersPane';
import type { ShipPane } from './shipPane';
import { forget, recentTerminal, touch } from './focusHistory';
import { lookup, type Action } from './keymap';
import { stableKey, type TerminalItem } from './needsYouModel';
import { needsYouStore } from './needsYouStore';
import { cyclePane } from './zoom';
import { autoDir, close, computeRects, findPath, insertAtEdge, leaves, neighbor, resizePane } from './layout';
import type { CellSize, Direction, Layout, Rect } from './layout';
import { LiveSettings } from './liveSettings';
import { TerminalPane } from './pane';
import { PaneAttention } from './paneAttention';
import { PaneLights } from './paneLights';
import type { PaneRun } from './paneRunModel';
import type { RunTerminal } from './paneRunTracker';
import { PaneDrag, type PaneDragContext } from './paneDrag';
import { PaneFactory, type PaneFactoryContext } from './paneFactory';
import { knownForgeSources as forgeSourcesOf } from './paneInfo';
import * as routing from './paneRouting';
import { specForKind } from './paneSpecModel';
import { PathDrop, type PathDropContext } from './pathDrop';
import type { PathDrag } from './pathDragLayer';
import { paneKindInfo, type PaneKind } from './paneKinds';
import { normalizePaneName, renamedPaneName } from './paneNameModel';
import { RegistryPush, registryEntry, type PaneRegistryEntry } from './paneRegistryModel';
import { BackgroundTabsLayer } from './backgroundTabsLayer';
import { clusterDepth, recedeLeg, riseLeg } from './backgroundTabsModel';
import type { PaneView } from './paneView';
import { fallbackRuns } from './keyFallback';
import { scratchDelete, type PtyActivity } from './persistence';
import { queryDelete } from './databaseApi';
import { DatabasePane } from './databasePane';
import type { PtyRef, SavedTab, SavedWorkspace } from './savedWorkspace';
import type { SearchOptions } from './searchOptions';
import { SearchPane } from './searchPane';
import { ScratchPane } from './scratchPane';
import { applyScrim, nextScrim, scrimFromSettings, type ScrimState } from './scrim';
import type { HookEvent, Session } from './sessions';
import type { SessionsOrigin } from './sessionHistoryModel';
import { saveSetting, type Settings, type SettingsPayload } from './settings';
import { PaneStatus, type PaneStatusContext } from './paneStatus';
import { TabStore } from './tabStore';
import { TabTransition } from './tabTransition';
import { TabView, type TabViewContext } from './tabView';
import { addTab, closeTab as closeTabState, renameTab as renameTabState, type TabState } from './tabs';
import { reorderTab as reorderTabState, switchTab as switchTabState } from './tabs';
import { showToast } from './toast';
import { dispatchAction, type DispatchContext } from './workspaceDispatch';
import * as persistence from './workspacePersistence';
import { WorkspaceSessions } from './workspaceSessions';
import type { Edge, LaunchTarget, OpenDatabaseOptions, OpenPaneOptions, OpenTerminalOptions, PaneSpec } from './workspaceTypes';
import type { TabInfo, TerminalInfo, WorkspaceHooks } from './workspaceTypes';
import { osName, supports } from './platform';

export type { DragSource };
export type { LaunchTarget, OpenPaneOptions, OpenTerminalOptions, PaneSpec, TabInfo, TerminalInfo, WorkspaceHooks };

/** Every narrow view of the workspace its helper modules act through, built once by `context`. */
type WorkspaceContext = PaneFactoryContext &
  PathDropContext &
  routing.PaneRoutingContext &
  DispatchContext &
  persistence.PersistenceContext &
  PaneDragContext &
  TabViewContext &
  PaneStatusContext;

/**
 * Owns the tabs, each with its own split tree, focus, and collapsed panes, plus every pane of
 * every kind and the scrim state (docs/design/workspace.md sections 4.2, 4.3, 4.10, 4.11).
 * Everything that acts on "the" tree or focus acts on the active tab. A tab's `focusedId` is always
 * an expanded pane, or '' when none is.
 */
export class Workspace {
  private readonly store = new TabStore();
  private readonly paneViews = new Map<string, PaneView>();
  private readonly hosts = new Map<string, HTMLElement>();
  /** Terminals take `p<n>`, every other kind `v<n>`, so saved keys never collide across kinds. */
  private nextId = 1;
  private nextViewId = 1;
  private readonly config: LiveSettings;
  private readonly ctx: WorkspaceContext;
  private readonly factory: PaneFactory;
  private readonly pathDrop: PathDrop;
  private readonly paneDrag: PaneDrag;
  // Whether the keydown in flight already reached `dispatch`; reset in the capture phase.
  private keyOffered = false;
  private readonly tabView: TabView;
  /** Made on the first animated switch, since the #drift layer and matchMedia need a document. */
  private transition: TabTransition | null = null;
  /** Design 4.30 background tab clusters; null when there is no #drift layer. */
  private readonly backgroundTabs: BackgroundTabsLayer | null;
  private readonly status: PaneStatus;
  private scrim: ScrimState;
  /** Tracked locally so quick repeats don't act on a size the file watcher hasn't reported back yet. */
  private fontSize: number;
  private readonly listeners = new Set<() => void>();
  private readonly actionListeners = new Set<(action: Action) => void>();
  private readonly sessions = new WorkspaceSessions();
  /** Container shell pane ids to their container's name. */
  private readonly containerShells = new Map<string, string>();
  /** Pane ids to the names users gave them; an unnamed pane has no entry. */
  private readonly paneNames = new Map<string, string>();
  /** Terminals a `bb` command opened, which `bb term read` and `send` may use without asking. */
  private readonly cliOpened = new Set<string>();
  /** Terminals whose "Let agents read and type here" is on. */
  private readonly agentsAllowed = new Set<string>();
  /** The command each `bb term -- <command>` terminal was opened to run. */
  private readonly launchCommands = new Map<string, string>();
  /** Pushes the panes to the core's registry for `bb` (docs/design/app.md section 3.13). */
  private readonly registry: RegistryPush;
  private registryShapeSent = '';
  private readonly attention: PaneAttention;
  private readonly lights: PaneLights;
  private readonly findBar = new FindBar();
  /** Pane ids, most recently focused first; Send targets the newest terminal in the pad's tab. */
  private focusOrder: string[] = [];
  /** Design 4.26: the CI run each terminal shows on its card. */
  private readonly paneRuns = new Map<string, PaneRun>();
  /** The last terminal rows sent to Needs you, serialized, so an unchanged feed sends nothing. */
  private needsFeed: string | null = null;
  /** Where Ctrl+Shift+N last landed, kept while focus stays where that walk left it. */
  private walkAt: WalkPosition | null = null;
  private walkFocus = '';
  private walking = false;

  constructor(
    private readonly root: HTMLElement,
    payload: SettingsPayload,
    private readonly hooks: WorkspaceHooks = {},
  ) {
    this.config = new LiveSettings(payload);
    this.fontSize = payload.settings.font.size;
    this.scrim = scrimFromSettings(payload.settings.scrim);
    applyScrim(document.documentElement, this.scrim);
    applyAccent(document.documentElement, payload.settings.accentColor);
    applyContentText(document.documentElement, contentTextColor(payload.settings.contentTextColor, payload.settings.accentColor));
    applyScheme(document.documentElement, resolveScheme(payload.settings.codeColors.scheme, payload.settings.accentColor));
    applyUiScale(document.documentElement, payload.settings.uiScale);
    applyTextScale(document.documentElement, this.fontSize);
    this.ctx = this.context();
    this.status = new PaneStatus(this.ctx);
    this.tabView = new TabView(this.ctx);
    this.paneDrag = new PaneDrag(this.ctx);
    this.pathDrop = new PathDrop(this.ctx);
    this.factory = new PaneFactory(this.ctx);
    this.attention = new PaneAttention({
      isSeen: (id) => this.isSeen(id),
      host: (id) => this.hosts.get(id),
      onRaised: (id, cause) => this.hooks.onAttention?.(id, cause),
    });
    this.lights = new PaneLights(() => ({
      rects: this.tabView.paneRects(),
      attention: new Set([...this.hosts.keys()].filter((id) => this.attention.has(id))),
    }));
    this.lights.apply(payload.settings);
    this.backgroundTabs = this.createBackgroundTabs();
    this.backgroundTabs?.setEnabled(payload.settings.showBackgroundTabs);
    window.addEventListener('focus', () => {
      const cleared = this.attention.clearIfSeen(this.store.focusedId);
      if (this.clearDoneIfSeen() || cleared) this.notify();
    });
    // Capture runs first, so the bubble-phase fallback knows whether a pane offered the key.
    window.addEventListener('keydown', () => (this.keyOffered = false), true);
    // Bubble phase, so inputs that stop propagation of their own keys (the favorites picker) win.
    window.addEventListener('keydown', (e) => this.onUnownedKey(e));
    this.registry = new RegistryPush(
      () => this.registryEntries(),
      (entries) => invoke('panes_set', { entries }),
    );
    this.onChange(() => this.pushRegistry());
  }

  /** The one object the helper modules act through; each sees it only as its own narrow context. */
  private context(): WorkspaceContext {
    return {
      store: this.store,
      paneViews: this.paneViews,
      hosts: this.hosts,
      root: this.root,
      hooks: this.hooks,
      containerShells: this.containerShells,
      paneNames: this.paneNames,
      cliOpened: this.cliOpened,
      agentsAllowed: this.agentsAllowed,
      sessions: this.sessions,
      findBar: this.findBar,
      fixAgentHost: this,
      keymap: () => this.config.keymap,
      paneSettings: () => this.paneSettings(),
      defaultProfile: () => this.config.settings.shell.defaultProfile,
      focusOrder: () => this.focusOrder,
      isBound: (ptyId) => this.sessions.bound(ptyId) !== null,
      runsClaudeCode: (ptyId) => this.sessions.bound(ptyId)?.agent === 'claude',
      dispatch: (a) => this.dispatch(a),
      terminal: (id) => this.terminal(id),
      scratch: (id) => this.scratch(id),
      folderForNew: () => this.folderForNew(),
      fontSize: () => this.fontSize,
      setFontSize: (size) => this.setFontSize(size),
      cycleScrim: () => this.cycleScrim(),
      toggleBackgroundTabs: () => this.toggleBackgroundTabs(),
      toggleFilesView: () => {
        const view = this.paneViews.get(this.store.focusedId);
        if (!(view instanceof FilesPane)) return false;
        view.toggleView();
        return true;
      },
      layoutCell: () => this.layoutCell(),
      paneRects: () => this.tabView.paneRects(),
      containerRect: () => this.containerRect(),
      takeId: () => this.takeId(),
      takeIdFor: (kind) => this.takeIdFor(kind),
      createHost: (id) => this.factory.createHost(id),
      render: () => this.tabView.render(),
      notify: () => this.notify(),
      mount: (id, tree, spec) => this.mount(id, tree, spec),
      buildPane: (id, host, spec, expanded, onReady) => this.factory.buildPane(id, host, spec, expanded, onReady),
      startPane: (id, pane) => this.factory.startPane(id, pane),
      openOffscreen: (id, spec, onReady) => this.factory.openOffscreen(id, spec, onReady),
      hideTab: (tab) => this.tabView.hideTab(tab),
      setFocused: (id) => this.setFocused(id),
      paneChanged: (id) => this.paneChanged(id),
      onCommand: (id, ev) =>
        this.sessions.onCommand(id, ev, this.isSeen(id), this.config.settings.terminal.doneAfterSeconds),
      onProgram: (id, prev, next) => this.sessions.onProgram(id, prev, next, this.isSeen(id)),
      onBell: (id) => {
        if (this.attention.bell(id)) this.notify();
      },
      onDragHover: (pos) => this.hooks.onDragHover?.(pos),
      focusPane: (id) => this.focusPane(id),
      expandPane: (id) => this.expandPane(id),
      collapsePane: (id) => this.collapsePane(id),
      closePane: (id) => this.closePane(id),
      requestClosePane: (id) => this.requestClosePane(id),
      requestCloseTab: (id) => this.requestCloseTab(id),
      toggleZoom: () => this.toggleZoom(),
      openKindMenu: (id) => this.status.strip(id)?.openKindMenu(),
      openPinMenu: (id) => this.status.strip(id)?.openPinMenu(),
      beginPaneRename: (id) => this.status.strip(id)?.beginRename(),
      paneRenamed: (id, value) => this.paneRenamed(id, value),
      agentAccess: (id) => this.agentAccess(id),
      setAgentsAllowed: (id, on) => this.setAgentsAllowed(id, on),
      replaceKind: (id, kind) => this.replaceKind(id, kind),
      startDrag: (source, e) => this.startDrag(source, e),
      moveToNewTab: (id) => this.moveToNewTab(id),
      canMoveToNewTab: (id) => this.paneDrag.canMoveToNewTab(id),
      startPathDrag: (paths, e, move) => this.startPathDrag(paths, e, move),
      insertPathIntoTab: (id, paths, baseRoot) => this.pathDrop.insertPathIntoTab(id, paths, baseRoot),
      insertTextIntoTab: (id, text) => this.pathDrop.insertTextIntoTab(id, text),
      sendSelectionIntoTab: (id, sel, baseRoot) => void this.pathDrop.sendSelectionIntoTab(id, sel, baseRoot),
      send: (padId, text) => this.pathDrop.send(padId, text),
      scratchSavedAs: (id, path) => this.scratchSavedAs(id, path),
      split: (side) => this.split(side),
      moveFocus: (direction) => this.moveFocus(direction),
      cyclePaneFocus: (step) => this.cyclePaneFocus(step),
      resizePane: (direction) => this.resizePane(direction),
      newTab: (cwd?: string) => this.newTab(cwd),
      switchTab: (id) => this.switchTab(id),
      nextAttention: () => this.nextAttention(),
      openPane: (spec, opts) => this.openPane(spec, opts),
      openDatabase: (opts) => this.openDatabase(opts),
      openTerminal: (cwd, opts) => this.openTerminal(cwd, opts),
      openLayout: (saved, name) => this.openLayout(saved, name),
      openLocalBrowser: (url, opts) => this.openLocalBrowser(url, opts),
      showFiles: (req, opts) => this.showFiles(req, opts),
      showGit: (root, opts) => this.showGit(root, opts),
      showSearch: (root, query, opts, options) => this.showSearch(root, query, opts, options),
      titleForPty: (ptyId) => this.titleForPty(ptyId),
      revealPty: (ptyId) => this.revealPty(ptyId),
      titleOf: (id) => this.status.title(id),
      markCollapsed: (id) => this.markCollapsed(id),
      showActive: () => this.tabView.showActive(),
      forgetZoom: (tabId) => this.tabView.forget(tabId),
      strip: (id) => this.status.strip(id),
      paneStatus: () => this.status,
      keep: (host) => this.tabView.keep(host),
      hasAttention: (id) => this.attention.has(id),
      observeAttention: (id, status) => this.attention.observe(id, status),
      paneRun: (id) => this.paneRuns.get(id) ?? null,
      syncFindBar: () => this.syncFindBar(),
    };
  }

  /** Adds the first pane, or splits the focused pane when one exists. */
  addPane(cwd?: string): void {
    if (this.store.tree) {
      this.split('auto');
      return;
    }
    const id = this.takeId();
    this.mount(id, { kind: 'pane', paneId: id }, { kind: 'terminal', cwd });
  }

  /** Opens a terminal in `cwd`: collapsed, docked at a target, or split from the focused pane. */
  openTerminal(cwd?: string, opts: OpenTerminalOptions = {}): void {
    this.openPane({ kind: 'terminal', cwd, profile: opts.profile }, opts);
  }

  /**
   * Design 4.11 Opening: a pane of any kind, alone in a new tab, collapsed, docked at a target,
   * or split from the focused pane; with no room it opens collapsed.
   */
  openPane(spec: PaneSpec, opts: OpenPaneOptions = {}): string | undefined {
    const id = this.takeIdFor(spec.kind);
    if (spec.kind === 'terminal') {
      if (opts.openedByCli) spec = { ...spec, openedByCli: true };
      if (spec.initialInput) this.launchCommands.set(id, spec.initialInput);
    }
    if (opts.tab) {
      const prev = this.store.active;
      this.store.state = addTab(this.store.state, this.store.emptyTab());
      this.tabView.hideTab(prev);
      this.mount(id, { kind: 'pane', paneId: id }, spec);
      return id;
    }
    if (opts.collapsed) {
      this.openCollapsed(id, spec);
      return id;
    }
    if (!this.store.tree) {
      this.mount(id, { kind: 'pane', paneId: id }, spec);
      return id;
    }
    const cell = this.layoutCell();
    if (!cell) return undefined;
    const container = this.containerRect();
    let next: Layout | null = null;
    let displaced: string | null = null;
    if (opts.dock) {
      const r = applyDock(this.store.tree, id, false, opts.dock, container, cell);
      if (r.kind === 'ok') {
        next = r.tree;
        displaced = r.displaced;
      }
    } else {
      next = expandInto(this.store.tree, this.store.focusedId, id, container, cell);
    }
    if (!next) {
      showToast('Not enough room for another pane; opened it collapsed');
      this.openCollapsed(id, spec);
      return id;
    }
    if (displaced) this.markCollapsed(displaced);
    this.mount(id, next, spec);
    return id;
  }

  /**
   * Opens a Database pane as a split (docs/design/database.md section 4.33), beside `fromPaneId`
   * when given. `connectionId` connects a saved connection; `draft` opens the connection dialog
   * on an unsaved one.
   */
  openDatabase(opts: OpenDatabaseOptions = {}): void {
    const { fromPaneId, connectionId, draft } = opts;
    if (fromPaneId && !this.store.isCollapsed(fromPaneId) && this.paneViews.has(fromPaneId)) {
      this.focusPane(fromPaneId);
    }
    this.openPane({ kind: 'database', ...(connectionId && { connectionId }), ...(draft && { draft }) });
  }

  applySettings(payload: SettingsPayload): void {
    this.config.update(payload);
    this.fontSize = this.config.settings.font.size;
    this.scrim = scrimFromSettings(this.config.settings.scrim);
    applyScrim(document.documentElement, this.scrim);
    applyAccent(document.documentElement, this.config.settings.accentColor);
    const { contentTextColor: mode, accentColor } = this.config.settings;
    applyContentText(document.documentElement, contentTextColor(mode, accentColor));
    applyScheme(document.documentElement, resolveScheme(this.config.settings.codeColors.scheme, accentColor));
    applyUiScale(document.documentElement, this.config.settings.uiScale);
    applyTextScale(document.documentElement, this.fontSize);
    for (const pane of this.paneViews.values()) pane.applySettings(this.config.settings);
    this.lights.apply(this.config.settings);
    this.backgroundTabs?.setEnabled(this.config.settings.showBackgroundTabs);
  }

  private setFontSize(size: number): void {
    if (size === this.fontSize) return;
    this.fontSize = size;
    applyTextScale(document.documentElement, size);
    const settings = this.paneSettings();
    for (const pane of this.paneViews.values()) pane.applySettings(settings);
    saveSetting(['font', 'size'], size).catch((err: unknown) =>
      showToast(`Could not save the text size: ${String(err)}`),
    );
  }

  /** Splits the focused pane, opening the new terminal on `side`. */
  split(side: Edge | 'auto'): void {
    const cell = this.layoutCell();
    if (!this.store.tree || !this.paneViews.has(this.store.focusedId) || !cell) return;
    const container = this.containerRect();
    let edge: Edge;
    if (side === 'auto') {
      const rect = computeRects(this.store.tree, container).get(this.store.focusedId);
      if (!rect) return;
      edge = autoDir(rect) === 'row' ? 'right' : 'bottom';
    } else {
      edge = side;
    }
    const id = `p${this.nextId}`;
    const next = insertAtEdge(this.store.tree, this.store.focusedId, id, edge, container, cell);
    if (next === this.store.tree) {
      showToast('Not enough room to split the pane');
      return;
    }
    this.takeId();
    this.mount(id, next, { kind: 'terminal', cwd: this.folderForNew() });
  }

  /**
   * Every terminal, collapsed ones included, grouped by tab in strip order; within a tab, in
   * the order they were opened or moved in.
   */
  terminals(): TerminalInfo[] {
    return this.panes().filter((p): p is TerminalInfo => p.kind === 'terminal');
  }

  /** Every pane of every kind as a dashboard card input, in the order of `terminals()`. */
  panes(): PaneCardInput[] {
    const out: PaneCardInput[] = [];
    for (const tab of this.store.state.tabs) {
      for (const paneId of tab.panes) {
        const input = this.status.cardInput(tab, paneId);
        if (input) out.push(input);
      }
    }
    return out;
  }

  /** Panes that closing would lose work in: busy terminals and scratch pads with text. */
  busyPanes(tabId?: string): PaneCardInput[] {
    return this.panes().filter((p) => (tabId === undefined || p.tabId === tabId) && this.status.losesWork(p));
  }

  /** Tabs in strip order. */
  tabs(): TabInfo[] {
    return this.store.state.tabs.map((tab) => this.status.tabInfo(tab));
  }

  /**
   * Design 4.10: a tab with one default-profile terminal in `cwd`, or by default the focused
   * pane's folder.
   */
  newTab(cwd: string | undefined = this.folderForNew()): void {
    const prev = this.store.active;
    this.withTransition(() => {
      this.store.state = addTab(this.store.state, this.store.emptyTab());
      this.tabView.hideTab(prev);
      const id = this.takeId();
      this.mount(id, { kind: 'pane', paneId: id }, { kind: 'terminal', cwd });
    });
  }

  switchTab(id: string): void {
    if (id === this.store.activeId || !this.store.state.tabs.some((t) => t.id === id)) return;
    const prev = this.store.active;
    this.withTransition(() => {
      this.store.state = switchTabState(this.store.state, id);
      this.tabView.hideTab(prev);
      this.tabView.showActive();
    });
    this.notify();
    // A tab switched to mid-drag has different pane rects.
    this.paneDrag.refresh();
  }

  /**
   * Design 4.28: goes to the next Needs you row after the current one, in any tab: the row the
   * last walk landed on while focus has not moved since, else the focused terminal. With nothing
   * to walk it cycles the agent terminals. The walk never ends a zoom (design 4.2): a target
   * hidden by its tab's zoom becomes the zoomed pane, and the tab it leaves keeps its zoom. A
   * collapsed target is expanded, which changes its tree and so ends that tab's zoom.
   */
  nextAttention(): void {
    this.feedNeedsYou();
    const items = needsYouStore.walkItems(this.config.settings.needsYou.walkAll);
    const keys = items.map(stableKey);
    const focused = this.store.focusedId;
    const here = items.findIndex((i) => i.kind === 'terminal' && i.paneId === focused);
    const at = this.walkAt ?? (here >= 0 ? { key: keys[here], index: here } : null);
    const index = nextInWalk(keys, at);
    if (index !== null) {
      const item = items[index];
      this.walking = true;
      try {
        // A terminal is ours to reveal, so the walk works before main.ts sets the store's opener.
        if (item.kind === 'terminal') this.revealPane(item.paneId, true);
        else needsYouStore.activate(item);
      } finally {
        this.walking = false;
      }
      this.walkAt = { key: keys[index], index };
      this.walkFocus = this.store.focusedId;
      return;
    }
    const agents: string[] = [];
    for (const tab of this.store.state.tabs) {
      // Reading order, then collapsed cards, so the cycle walks the screen.
      for (const paneId of [...(tab.tree ? leaves(tab.tree) : []), ...tab.collapsed]) {
        const term = this.terminal(paneId);
        if (term && this.sessions.bound(term.ptyId) !== null) agents.push(paneId);
      }
    }
    const target = nextAgent(agents, focused);
    if (target === null) {
      showToast('Nothing needs you, and no agent sessions are open');
      return;
    }
    this.walkAt = null;
    this.revealPane(target, true);
  }

  /**
   * Focuses the pane in whatever tab holds it, expanding it when collapsed. With `keepZoom` (the
   * Needs you walk), a zoomed tab moves its zoom to the pane instead of ending it.
   */
  revealPane(paneId: string, keepZoom = false): void {
    if (!this.paneViews.has(paneId)) return;
    const tab = this.store.tabOf(paneId);
    if (this.store.isCollapsed(paneId)) this.expandPane(paneId);
    else if (keepZoom && tab) this.tabView.moveZoom(tab.id, tab.tree, paneId, () => this.focusPane(paneId));
    else this.focusPane(paneId);
  }

  /** A terminal's title and why it is waiting, for a notification (design 4.7). */
  waitingNotice(paneId: string): { title: string; reason: string } {
    return { title: this.status.title(paneId), reason: this.status.waitingReason(paneId) };
  }

  /** Closes every pane in the tab without asking; `requestCloseTab` asks first. */
  closeTab(id: string): void {
    const tab = this.store.find(id);
    if (!tab) return;
    const wasActive = id === this.store.activeId;
    for (const paneId of tab.panes) this.forgetPane(paneId);
    this.tabView.forget(id);
    const next = closeTabState(this.store.state, id);
    if (!next) {
      this.closeWindow();
      return;
    }
    this.store.state = next;
    if (wasActive) this.tabView.showActive();
    this.notify();
  }

  /** Closes the tab, first asking through `onConfirmCloseTab` when closing would lose work. */
  async requestCloseTab(id: string): Promise<void> {
    if (!this.store.state.tabs.some((t) => t.id === id)) return;
    const busy = this.busyPanes(id);
    if (busy.length > 0 && this.hooks.onConfirmCloseTab) {
      if (!(await this.hooks.onConfirmCloseTab(id, busy))) {
        this.paneViews.get(this.store.focusedId)?.focus();
        return;
      }
    }
    this.closeTab(id);
  }

  /** A blank name returns the tab to following its focused pane. */
  renameTab(id: string, name: string): void {
    this.store.state = renameTabState(this.store.state, id, name);
    this.notify();
  }

  /**
   * Names the pane, or with null (or a blank name) clears it, restoring its automatic title. The
   * name is trimmed and capped (`normalizePaneName`). False for an unknown pane id.
   */
  setPaneName(paneId: string, name: string | null): boolean {
    if (!this.paneViews.has(paneId)) return false;
    const next = normalizePaneName(name);
    if (next === (this.paneNames.get(paneId) ?? null)) return true;
    if (next === null) this.paneNames.delete(paneId);
    else this.paneNames.set(paneId, next);
    this.status.refresh(paneId);
    this.notify();
    return true;
  }

  /** The title the pane shows: its name when it has one, else its automatic title; null for an unknown pane. */
  paneTitle(paneId: string): string | null {
    return this.paneViews.has(paneId) ? this.status.title(paneId) : null;
  }

  /** The scratch pad in the pane, in any tab, or null when it is not one. */
  scratchPad(paneId: string): ScratchPane | null {
    return this.scratch(paneId) ?? null;
  }

  /** The name the user gave the pane, or null when it shows its automatic title. */
  paneName(paneId: string): string | null {
    return this.paneNames.get(paneId) ?? null;
  }

  /**
   * Whether agents may read and type into the terminal through `bb term read` and `send`: it was
   * opened by a `bb` command, or the user turned on its "Let agents read and type here". The core
   * enforces both from the registry; this is what the strip shows.
   */
  agentAccess(paneId: string): { openedByCli: boolean; allowed: boolean } {
    return { openedByCli: this.cliOpened.has(paneId), allowed: this.agentsAllowed.has(paneId) };
  }

  /** Turns the terminal's "Let agents read and type here" on or off. False for a pane that is not a terminal. */
  setAgentsAllowed(paneId: string, on: boolean): boolean {
    if (!this.terminal(paneId)) return false;
    if (on === this.agentsAllowed.has(paneId)) return true;
    if (on) this.agentsAllowed.add(paneId);
    else this.agentsAllowed.delete(paneId);
    this.status.strip(paneId)?.setAgentAccess(this.agentAccess(paneId));
    this.notify();
    return true;
  }

  /**
   * Opening, closing, or getting a pty for a pane goes to the core at once, since a `bb` command
   * often follows it directly; everything else (titles, pad text, focus) takes the debounce.
   */
  private pushRegistry(): void {
    const key = this.registryShape();
    if (key === this.registryShapeSent) {
      this.registry.schedule();
      return;
    }
    this.registryShapeSent = key;
    this.registry.flush();
  }

  /** The panes the registry lists, with each terminal's pty, so a change to either shows. */
  private registryShape(): string {
    const parts: string[] = [];
    for (const tab of this.store.state.tabs) {
      for (const id of tab.panes) {
        if (!this.paneViews.has(id)) continue;
        parts.push(`${id}:${this.terminal(id)?.ptyId ?? ''}`);
      }
    }
    return parts.join(',');
  }

  /** Every pane of every tab as the core's registry takes it. */
  private registryEntries(): PaneRegistryEntry[] {
    const out: PaneRegistryEntry[] = [];
    for (const tab of this.store.state.tabs) {
      const tabTitle = this.status.tabInfo(tab).title;
      for (const id of tab.panes) {
        const pane = this.paneViews.get(id);
        if (!pane) continue;
        const term = this.terminal(id);
        const scratch = this.scratch(id);
        out.push(
          registryEntry({
            id,
            kind: pane.kind,
            tab: tabTitle,
            inActiveTab: tab.id === this.store.activeId,
            name: this.paneName(id),
            autoTitle: this.status.autoTitle(id),
            cwd: term ? (term.cwd ?? null) : pane.folder,
            focused: id === this.store.focusedId,
            collapsed: tab.collapsed.includes(id),
            ...(term && {
              ptyId: term.ptyId,
              launchCommand: this.launchCommands.get(id) ?? null,
              busy: this.status.status(id) === 'working',
              agent: this.sessions.bound(term.ptyId) !== null,
              openedByCli: this.cliOpened.has(id),
              agentsAllowed: this.agentsAllowed.has(id),
            }),
            ...(scratch && { empty: scratch.isEmpty() }),
          }),
        );
      }
    }
    return out;
  }

  /** An inline rename on the pane's strip ended; null was a cancel. Focus goes back to the focused pane. */
  private paneRenamed(paneId: string, value: string | null): void {
    if (value !== null) {
      const next = renamedPaneName(value, this.paneName(paneId), this.status.autoTitle(paneId));
      if (next !== undefined) this.setPaneName(paneId, next);
    }
    this.paneViews.get(this.store.focusedId)?.focus();
  }

  reorderTab(from: number, to: number): void {
    const next = reorderTabState(this.store.state, from, to);
    if (next === this.store.state) return;
    this.store.state = next;
    this.notify();
  }

  /**
   * Design 4.6, 4.9, and 4.11: appends the saved tab as the active tab, fixed to `name`, without
   * resuming Claude sessions; its scratch pads open fresh.
   */
  openLayout(saved: SavedTab, name: string): void {
    persistence.openLayout(this.ctx, saved, name);
  }

  /** Listeners run after state changes and must not re-render the layout. */
  onChange(cb: () => void): () => void {
    this.listeners.add(cb);
    return () => {
      this.listeners.delete(cb);
    };
  }

  /** Switches to the pane's tab first. Collapsed panes are ignored; expanding one is `expandPane`. */
  focusPane(paneId: string): void {
    const pane = this.paneViews.get(paneId);
    const tab = this.store.tabOf(paneId);
    if (!pane || !tab || this.store.isCollapsed(paneId)) return;
    if (tab.id !== this.store.activeId) {
      this.store.update(tab.id, { focusedId: paneId });
      this.switchTab(tab.id);
      return;
    }
    // A hidden pane of the zoomed tab (a card click) ends the zoom first.
    if (this.tabView.zoomedId !== null && paneId !== this.tabView.zoomedId) this.tabView.endZoom(tab.id);
    this.setFocused(paneId);
    pane.focus();
  }

  /**
   * Closes the pane without asking, expanded or collapsed, killing a terminal's shell or
   * deleting a pad's file; a tab's last closes the tab, the last tab the window.
   */
  closePane(id: string): void {
    const tab = this.store.tabOf(id);
    if (!this.paneViews.has(id) || !tab) return;
    const wasActive = tab.id === this.store.activeId;
    const inTree = this.store.removeFromTree(id);
    this.forgetPane(id);
    if (!this.store.removePane(id)) {
      this.closeWindow();
      return;
    }
    if (wasActive && this.store.activeId !== tab.id) this.tabView.showActive();
    else if (wasActive && inTree) this.tabView.render();
    this.notify();
  }

  /** Ctrl+W: a scratch pad or query with text asks through `onConfirmClosePane` first (design 4.15). */
  async requestClosePane(id: string): Promise<void> {
    const pad = this.pad(id);
    if (pad && !pad.isEmpty() && this.hooks.onConfirmClosePane) {
      if (!(await this.hooks.onConfirmClosePane(id))) {
        this.paneViews.get(this.store.focusedId)?.focus();
        return;
      }
    }
    this.closePane(id);
  }

  /** Design 4.3: leaves the tree like closing, but the pane stays alive off the DOM. */
  collapsePane(paneId: string): void {
    if (!this.store.tree || !this.paneViews.has(paneId) || !findPath(this.store.tree, paneId)) return;
    const target = focusAfterRemoval(this.store.tree, paneId, this.store.focusedId);
    this.store.tree = close(this.store.tree, paneId);
    this.store.focusedId = this.store.tree ? target : '';
    this.markCollapsed(paneId);
    this.tabView.render();
    this.notify();
  }

  /** Switches to the pane's tab, then splits its focused pane in the auto direction or fills an empty layout. */
  expandPane(paneId: string): void {
    const pane = this.paneViews.get(paneId);
    const tab = this.store.tabOf(paneId);
    if (!pane || !tab || !this.store.isCollapsed(paneId)) return;
    this.switchTab(tab.id);
    const cell = this.layoutCell() ?? pane.cellSize();
    const next = expandInto(this.store.tree, this.store.focusedId, paneId, this.containerRect(), cell);
    if (!next) {
      showToast('Not enough room to expand the pane');
      return;
    }
    this.store.tree = next;
    this.store.setCollapsed(paneId, false);
    this.store.focusedId = paneId;
    this.tabView.render();
    // After render, so the host is attached when WebGL loads and the refit runs.
    pane.setExpanded(true);
    pane.focus();
    this.notify();
  }

  /** Design 4.2 docking into the active tab; a null target is only valid while its layout is empty. */
  dock(paneId: string, target: DockTarget | null): void {
    this.paneDrag.dock(paneId, target);
  }

  /** Design 4.6: moves the pane into another tab without switching to it. */
  moveToTab(paneId: string, tabId: string): void {
    this.paneDrag.moveToTab(paneId, tabId);
  }

  /** Design 4.10: moves the pane into a new tab and switches to it. */
  moveToNewTab(paneId: string): void {
    this.paneDrag.moveToNewTab(paneId);
  }

  /** Starts a pointer drag that docks a pane or opens a folder where it drops. */
  startDrag(source: DragSource, e: PointerEvent): void {
    this.paneDrag.startDrag(source, e);
  }

  /**
   * Design 4.11 Kind menu: replaces the pane in place with a new pane of `kind`, asking first
   * when that would lose work.
   */
  async replaceKind(paneId: string, kind: PaneKind): Promise<void> {
    const old = this.paneViews.get(paneId);
    if (!old || old.kind === kind) return;
    const input = this.store.tabOf(paneId) ? this.status.cardInput(this.store.tabOf(paneId)!, paneId) : null;
    if (input && this.status.losesWork(input) && this.hooks.onConfirmReplace) {
      const ok = await this.hooks.onConfirmReplace(paneId, kind);
      if (!ok) {
        this.paneViews.get(this.store.focusedId)?.focus();
        return;
      }
    }
    // The pane or its tab may have changed while the dialog was open.
    const tab = this.store.tabOf(paneId);
    if (!tab || this.paneViews.get(paneId) !== old) return;
    this.swapPane(paneId, tab, specForKind(kind, old.folder, this.recentTerminalCwd(tab), () => this.hooks.getRepoFolder?.()));
  }

  /**
   * Design 4.15: a scratch pad saved to a file becomes a Files pane on that file, its preview
   * filling the pane, and the pad's own copy is deleted, so the file is the only copy.
   */
  private scratchSavedAs(paneId: string, path: string): void {
    const tab = this.store.tabOf(paneId);
    if (!tab || !(this.paneViews.get(paneId) instanceof ScratchPane)) return;
    const { folder, select } = pinTarget(path, path, false);
    this.swapPane(paneId, tab, { kind: 'files', folder, selected: select, expanded: true });
  }

  /** Replaces the pane with a new one built from `spec`, in the same spot; no confirmation. */
  private swapPane(paneId: string, tab: TabState, spec: PaneSpec): void {
    const kind = spec.kind;
    const id = this.takeIdFor(kind);
    const visible = tab.id === this.store.activeId && !tab.collapsed.includes(paneId);
    // The name belongs to the spot in the layout, so the replacement keeps it.
    const name = this.paneNames.get(paneId);
    this.store.replacePane(paneId, id);
    this.forgetPane(paneId);
    if (name) this.paneNames.set(id, name);
    if (visible) {
      const host = this.factory.createHost(id);
      this.store.focusedId = id;
      this.tabView.render();
      const pane = this.factory.buildPane(id, host, spec, true);
      pane.focus();
      this.notify();
      this.factory.startPane(id, pane);
      return;
    }
    this.factory.openOffscreen(id, spec);
    this.notify();
  }

  setSessions(sessions: Session[]): void {
    this.sessions.setSessions(sessions);
    let changed = false;
    for (const id of this.paneViews.keys()) {
      const term = this.terminal(id);
      if (term) this.sessions.settle(id, term.ptyId);
      const before = this.status.shown(id);
      if (this.status.refresh(id)) changed = true;
      if (this.status.shown(id) !== before) changed = true;
    }
    if (changed) this.notify();
  }

  /** Pane id of the terminal running the core's pty `ptyId` (`BASHBOARD_PANE_ID`), in any tab. */
  terminalForPty(ptyId: number): string | null {
    for (const id of this.paneViews.keys()) {
      if (this.terminal(id)?.ptyId === ptyId) return id;
    }
    return null;
  }

  /** The title of the terminal running pty `ptyId`, or null when no pane runs it. */
  titleForPty(ptyId: number): string | null {
    const id = this.terminalForPty(ptyId);
    return id === null ? null : this.status.title(id);
  }

  /** Brings forward the terminal running pty `ptyId`, in whatever tab holds it. */
  revealPty(ptyId: number): void {
    const id = this.terminalForPty(ptyId);
    if (id !== null) this.revealPane(id);
  }

  /**
   * Types `command` and Enter into the terminal running pty `ptyId` and brings it forward. It is
   * written as keystrokes, not pasted, since bash's bracketed paste would hold back the Enter.
   */
  runInPty(ptyId: number, command: string): void {
    const id = this.terminalForPty(ptyId);
    if (id === null) return;
    this.revealPane(id);
    this.terminal(id)?.typeText(`${command}\r`);
  }

  /**
   * The Sessions dialog's folder context for pane `paneId` (docs/design/sessions.md section 4.32): null unless
   * it is a terminal, outside a container, with a running pty and a known folder. `repoRoot` is
   * left for the caller to resolve.
   */
  sessionsOrigin(paneId: string | null): SessionsOrigin | null {
    if (paneId === null || this.containerShells.has(paneId)) return null;
    const term = this.terminal(paneId);
    const ptyId = term?.ptyId ?? null;
    const cwd = term?.cwd ?? null;
    if (ptyId === null || cwd === null) return null;
    return {
      paneId: ptyId,
      cwd,
      idle: !this.busyPanes().some((p) => p.paneId === paneId),
      agentBound: this.sessions.bound(ptyId) !== null,
      repoRoot: null,
    };
  }

  /**
   * Design 3.13: makes the pane's tab active and the source of the next split. A collapsed pane
   * has no place in the tree, so its tab's own focused pane is the source.
   */
  anchorOn(paneId: string): void {
    const tab = this.store.tabOf(paneId);
    if (!tab || !this.paneViews.has(paneId)) return;
    if (this.store.isCollapsed(paneId)) this.switchTab(tab.id);
    else this.focusPane(paneId);
  }

  /** Design 4.8: an unseen `Stop` for a terminal's bound session shows `done` on it. */
  onHook(ev: HookEvent): void {
    const byPty = ev.paneId === null ? null : this.terminalForPty(ev.paneId);
    const match = this.sessions.onHook(ev, byPty, this.terminalEntries(), (id) => this.isSeen(id));
    if (!match) return;
    this.status.refresh(match);
    this.notify();
  }

  /** Records a session's newest model (from the agent context stream) for the next save. */
  setSessionModel(sessionId: string, model: string | null): void {
    this.sessions.setModel(sessionId, model);
  }

  /**
   * Opens a terminal in `cwd` and pastes `text` without Enter once its shell is ready, for a
   * command pin (docs/design/dashboard.md section 4.6). Returns the new pane's id.
   */
  openTerminalWithPaste(cwd: string, text: string, opts: OpenTerminalOptions = {}): string | undefined {
    return this.openPane({ kind: 'terminal', cwd, profile: opts.profile, initialPaste: text }, opts);
  }

  /** Pastes into a terminal without Enter, as bracketed paste when the shell asked for it. */
  pasteIntoTerminal(id: string, text: string): void {
    this.terminal(id)?.pasteText(text);
  }

  /**
   * Opens a terminal in `cwd` and types `command` once its shell is ready, as restore does for a
   * resume. Returns the new pane's id, or undefined when there was no room for it.
   */
  openTerminalWithCommand(cwd: string | undefined, command: string, opts: OpenTerminalOptions = {}): string | undefined {
    return this.openPane({ kind: 'terminal', cwd, profile: opts.profile, initialInput: command }, opts);
  }

  /** Every terminal in every tab with its folder, agent, status, and focus recency, for Fix with agent. */
  agentTerminals(): AgentTerminal[] {
    const out: AgentTerminal[] = [];
    for (const paneId of this.paneViews.keys()) {
      const term = this.terminal(paneId);
      if (!term) continue;
      const rank = this.focusOrder.indexOf(paneId);
      out.push({
        paneId,
        folder: term.cwd,
        agent: this.sessions.bound(term.ptyId) !== null,
        status: this.status.status(paneId),
        recency: rank < 0 ? null : rank,
      });
    }
    return out;
  }

  /** Every terminal with its folder, most recently focused first, then in pane order; a new CI run binds to the first on its branch. */
  runTerminals(): RunTerminal[] {
    const ids = [...this.focusOrder, ...this.paneViews.keys()];
    const out: RunTerminal[] = [];
    const seen = new Set<string>();
    for (const paneId of ids) {
      const term = this.terminal(paneId);
      if (!term || seen.has(paneId)) continue;
      seen.add(paneId);
      out.push({ paneId, cwd: term.cwd });
    }
    return out;
  }

  /** Design 4.26: shows `run` on the terminal's card, or none. */
  setPaneRun(paneId: string, run: PaneRun | null): void {
    if (!this.paneViews.has(paneId)) return;
    if (run === null) this.paneRuns.delete(paneId);
    else this.paneRuns.set(paneId, run);
    this.notify();
  }

  /** Design 4.26: a bound run finished; marks the terminal like a long command unless it is seen. */
  paneRunFinished(paneId: string, kind: 'done' | 'failed'): void {
    if (!this.terminal(paneId)) return;
    this.sessions.onRun(paneId, kind === 'failed', this.isSeen(paneId));
    this.status.refresh(paneId);
    this.notify();
  }

  /** Design 4.9: layout leaves already hold pane ids, which double as saved keys. */
  snapshot(): SavedWorkspace {
    return persistence.snapshot(this.ctx);
  }

  /**
   * Design 4.9: a new shell per saved terminal and each pad with its saved text, tab by tab in
   * saved order. Expects an empty workspace and at least one saved tab.
   */
  restore(saved: SavedWorkspace, opts: { resumeSessions: boolean; scrollback: boolean; livePtys: readonly PtyRef[] }): void {
    persistence.restore(this.ctx, saved, opts);
  }

  /** Design 4.9: saves the terminals' scrollback for the next launch, or with `enabled` off, none. */
  async saveScrollback(enabled: boolean): Promise<void> {
    await persistence.saveScrollback(this.ctx, enabled);
  }

  /** Design 4.9: saves the scrollback of terminals with new output, each after `idle` resolves. */
  async saveChangedScrollback(idle: () => Promise<void>): Promise<void> {
    await persistence.saveChangedScrollback(this.ctx, idle);
  }

  /** Saves every pad's and Files editor's pending text now, for the window closing. */
  async flushPanes(): Promise<void> {
    await persistence.flushPanes(this.ctx);
  }

  /** The focused pane's box in window coordinates, or null when the tab has none on screen. */
  focusedPaneRect(): DOMRect | null {
    return this.tabView.paneRects().get(this.store.focusedId) ?? null;
  }

  /** Design 4.6 Launch: where launching `kind` at `root` would land, for the preview. */
  launchTarget(kind: PaneKind, root: string): LaunchTarget | null {
    return routing.launchTarget(this.ctx, kind, root);
  }

  /** Design 4.12: the folder in the active tab's Files pane for that repo, else a new one. */
  showFiles(req: FilesRequest, opts: OpenPaneOptions = {}): void {
    routing.showFiles(this.ctx, req, opts);
  }

  /** Design 4.13: the active tab's Git pane for that repo, else a new one. */
  showGit(root: string, opts: OpenPaneOptions = {}): GitPane | null {
    return routing.showGit(this.ctx, root, opts);
  }

  /** Design 4.14: opens a Search pane on the repo as a split of the focused pane, never reusing one. */
  showSearch(root: string, query = '', opts: OpenPaneOptions = {}, options?: SearchOptions): void {
    this.openPane({ kind: 'search', root, query, options }, opts);
  }

  /** Design 4.16: the first Containers pane, else a Containers tab, with those groups expanded. */
  openContainers(groupKeys: string[] = []): ContainersPane | null {
    return routing.openContainers(this.ctx, groupKeys);
  }

  /** Design 4.20: a Ship pane drilled into `target`, or on the Overview when it is null. */
  openShip(target: string | null, tab?: ShipTab): ShipPane | null {
    return routing.openShip(this.ctx, target, tab);
  }

  /** Design 4.19: the first Ports pane, else a Ports tab, selecting the `listenerKey` row. */
  openPorts(key?: string, showAll = false): void {
    routing.openPorts(this.ctx, key, showAll);
  }

  /**
   * Design 4.21: a Local Browser pane on `url`, null for its start page. Returns its pane id, or
   * undefined when none opened (no room, or a platform without the Local Browser).
   */
  openLocalBrowser(
    url: string | null,
    opts: { tab?: boolean; collapsed?: boolean; fromPaneId?: string } = {},
  ): string | undefined {
    if (!supports('localBrowser')) {
      // Links and `bb browse` still reach the page, in the system browser. The system browser
      // cannot open file:// urls through open_url, so a local HTML file has nowhere to go here.
      if (url?.startsWith('file:')) {
        showToast('Local HTML files open only in the Local Browser, which this platform does not have');
        return;
      }
      if (url) void invoke('open_url', { url }).catch((err: unknown) => console.warn('open_url failed', err));
      else showToast(`bb browse needs a localhost address on ${osName()}`);
      return undefined;
    }
    return routing.openLocalBrowser(this.ctx, url, opts);
  }

  /** The repos' pins changed; Files panes refresh their pin buttons. */
  pinsChanged(): void {
    for (const pane of this.paneViews.values()) if (pane instanceof FilesPane) pane.pinsChanged();
  }

  /** The primary branch changed, so every Git pane's worktree comparison is stale. */
  reloadWorktrees(): void {
    for (const pane of this.paneViews.values()) if (pane instanceof GitPane) pane.reloadWorktrees();
  }

  /** Redraws every pane's strip and the dashboard, for an input shared by all panes. */
  refreshStatuses(): void {
    for (const id of this.paneViews.keys()) this.status.refresh(id);
    this.notify();
  }

  setActivity(list: PtyActivity[]): void {
    if (!this.sessions.applyActivity(list, Date.now())) return;
    for (const id of this.paneViews.keys()) this.status.refresh(id);
    this.notify();
  }

  moveFocus(direction: Direction): void {
    if (!this.store.tree) return;
    // Design 4.2: the zoom ends first, then focus moves as usual.
    if (this.tabView.zoomedId !== null) this.tabView.endZoom(this.store.activeId);
    const id = neighbor(this.store.tree, this.store.focusedId, direction, this.containerRect());
    if (!id) return;
    this.setFocused(id);
    this.paneViews.get(id)?.focus();
  }

  /** Design 4.2: focuses the next or previous expanded pane in reading order; a zoomed tab stays zoomed on it. */
  cyclePaneFocus(step: 1 | -1): void {
    const tree = this.store.tree;
    const id = cyclePane(tree, this.store.focusedId, step);
    if (id === null) return;
    this.tabView.moveZoom(this.store.activeId, tree, id, () => this.setFocused(id));
    this.paneViews.get(id)?.focus();
  }

  resizePane(direction: Direction): void {
    const cell = this.layoutCell();
    if (!this.store.tree || !cell || this.tabView.zoomedId !== null) return;
    const next = resizePane(this.store.tree, this.store.focusedId, direction, this.containerRect(), cell);
    if (next === this.store.tree) return;
    this.store.tree = next;
    this.tabView.render();
  }

  private dispatch(action: Action): boolean {
    this.keyOffered = true;
    for (const cb of this.actionListeners) cb(action);
    return dispatchAction(this.ctx, action);
  }

  /** Every action run from a key or the palette, before it runs. */
  onAction(cb: (action: Action) => void): void {
    this.actionListeners.add(cb);
  }

  private cycleScrim(): void {
    this.scrim = nextScrim(this.scrim, this.config.settings.scrim.blurPx);
    applyScrim(document.documentElement, this.scrim);
    saveSetting(['scrim', 'opacity'], this.scrim.opacity).catch((err: unknown) =>
      showToast(`Could not save the scrim setting: ${String(err)}`),
    );
  }

  /**
   * Workspace keys that nothing nearer the target ran (docs/design/keys.md section 4.5).
   * Focus can fall to the body: Chromium moves it there when the focused element is disabled,
   * hidden, or removed, which non-terminal panes do routinely (a Push button disabling while it
   * runs, a refresh rebuilding the row that was clicked), so such a key is redelivered to the
   * focused pane. Focus can also sit on an element inside a pane that never consults the keymap
   * (a terminal's find bar, a toolbar button, an inline rename field); the key runs here.
   * Elements outside the panes (dialogs, the palette, the dashboard) keep their keys.
   */
  private onUnownedKey(e: KeyboardEvent): void {
    if (e.defaultPrevented || this.paneDrag.isActive()) return;
    const t = e.target instanceof HTMLElement ? e.target : null;
    if (this.store.tree && t === document.body && this.redeliverToPane(e)) return;
    const inPane = t !== null && t !== document.body && t.closest('.pane') !== null;
    if (!inPane) {
      if (this.store.tree && t !== document.body) return;
      if (t && (t.isContentEditable || t.tagName === 'INPUT' || t.tagName === 'TEXTAREA')) return;
    }
    const action = lookup(this.config.keymap, e);
    if (!fallbackRuns(action, this.keyOffered, inPane) || !this.dispatch(action)) return;
    e.preventDefault();
    e.stopPropagation();
  }

  /**
   * Refocuses the focused pane and hands it a copy of a key that landed on the body, so the
   * key gets the pane's full handling (its own keys such as list arrows, Enter, and a preview's
   * Ctrl+F, then the workspace keys) rather than only the workspace's. False when no pane
   * took focus. A copy cannot type a character, so the one key that orphaned a text field is lost.
   */
  private redeliverToPane(e: KeyboardEvent): boolean {
    this.paneViews.get(this.store.focusedId)?.focus();
    const target = document.activeElement;
    if (!(target instanceof HTMLElement) || target === document.body) return false;
    // KeyboardEventInit takes every field chordFromEvent and the panes read.
    const copy = new KeyboardEvent(e.type, e);
    if (!target.dispatchEvent(copy)) e.preventDefault();
    e.stopPropagation();
    return true;
  }

  /** Runs the workspace action bound to a key pressed outside any pane; true when one ran. */
  runKey(e: KeyboardEvent): boolean {
    const action = lookup(this.config.keymap, e);
    return action !== null && this.dispatch(action);
  }

  /** The action bound to a key, without running it. */
  keyAction(e: KeyboardEvent): Action | null {
    return lookup(this.config.keymap, e);
  }

  /** Runs an action as its key would, for the command palette. */
  runAction(action: Action): boolean {
    return this.dispatch(action);
  }

  /**
   * Design 4.30: runs a change of the active tab, with the outgoing panes receding and the
   * incoming ones rising around it when `tabTransition` is on. With background tabs shown, the incoming panes
   * come forward from their cluster and the outgoing ones shrink into theirs.
   */
  private withTransition(change: () => void): void {
    const transition = this.tabTransition();
    const clusters = this.backgroundTabs?.isEnabled ? this.backgroundTabs : null;
    if (!transition) {
      change();
      clusters?.sync();
      return;
    }
    const outgoingTab = this.store.activeId;
    const ghosts = transition.capture(
      this.onScreenHosts().map(([id, host, rect]) => ({ id, host, rect, snapshot: this.terminal(id)?.snapshot() ?? null })),
    );
    const from = clusters?.paneRects() ?? new Map<string, DOMRect>();
    change();
    clusters?.sync();
    const into = clusters?.arrive(outgoingTab) ?? new Map<string, DOMRect>();
    const incoming = this.onScreenHosts();
    const restOf = new Map(incoming.map(([id, , rect]) => [id, rect]));
    const ghostRect = new Map(ghosts.map((g) => [g.id, g.rect]));
    transition.play(
      ghosts,
      incoming.map(([id, host]) => ({ id, host })),
      () => {
        clusters?.settle();
        // The drag overlay read the panes' rects mid-rise, scaled; it reads them again at rest.
        this.paneDrag.refresh();
      },
      {
        outgoing: (id) => {
          const target = into.get(id);
          const rest = ghostRect.get(id);
          return target && rest ? recedeLeg(rest, target) : null;
        },
        incoming: (id) => {
          const start = from.get(id);
          const rest = restOf.get(id);
          return start && rest ? riseLeg(start, rest) : null;
        },
      },
    );
  }

  /** Design 4.30 background tabs: the clusters read the tabs, their statuses, and the pane area. */
  private createBackgroundTabs(): BackgroundTabsLayer | null {
    const layer = document.getElementById('drift');
    if (!layer) return null;
    return new BackgroundTabsLayer(layer, this.root, {
      tabs: () =>
        this.store.state.tabs.map((tab) => {
          const info = this.status.tabInfo(tab);
          return { id: tab.id, tree: tab.tree, panes: tab.panes, depth: clusterDepth(info.attention, info.status) };
        }),
      activeId: () => this.store.activeId,
      area: () => {
        const r = this.root.getBoundingClientRect();
        return { x: r.left, y: r.top, width: r.width, height: r.height };
      },
      card: (id) => {
        const kind = this.paneViews.get(id)?.kind ?? 'terminal';
        return { icon: paneKindInfo(kind).icon, title: this.status.title(id) };
      },
      terminal: (id) => this.terminal(id) ?? null,
    });
  }

  /** Shows or hides the other tabs in the background, saved to `showBackgroundTabs`. */
  private toggleBackgroundTabs(): void {
    const next = !this.config.settings.showBackgroundTabs;
    this.backgroundTabs?.setEnabled(next);
    saveSetting(['showBackgroundTabs'], next).catch((err: unknown) => showToast(`Could not save the setting: ${String(err)}`));
  }

  private tabTransition(): TabTransition | null {
    if (!this.config.settings.tabTransition || document.hidden) return null;
    const layer = document.getElementById('drift');
    if (!layer) return null;
    this.transition ??= new TabTransition(layer);
    return this.transition;
  }

  private onScreenHosts(): Array<[string, HTMLElement, DOMRect]> {
    const out: Array<[string, HTMLElement, DOMRect]> = [];
    for (const [id, rect] of this.tabView.paneRects()) {
      const host = this.hosts.get(id);
      if (host) out.push([id, host, rect]);
    }
    return out;
  }

  /** Attaches and sizes the host via render before the pane builds in it, since start() fits to it. */
  private mount(id: string, tree: Layout, spec: PaneSpec): void {
    const host = this.factory.createHost(id);
    this.store.addToActive(id, false);
    this.store.tree = tree;
    this.store.focusedId = id;
    this.tabView.render();
    const pane = this.factory.buildPane(id, host, spec, true);
    pane.focus();
    this.notify();
    this.factory.startPane(id, pane);
  }

  private openCollapsed(id: string, spec: PaneSpec): void {
    this.store.addToActive(id, true);
    this.factory.openOffscreen(id, spec);
    this.notify();
  }

  /** Starts an in-app path drag (v0.2.0 design section 6) from a row's pointerdown. */
  startPathDrag(paths: string[], e: PointerEvent, move?: PathDrag['move']): void {
    this.pathDrop.startPathDrag(paths, e, move);
  }

  /** The expanded terminal or scratch pad in the active tab under the point, or null. */
  pathTargetAt(x: number, y: number): string | null {
    return this.pathDrop.pathTargetAt(x, y);
  }

  setPathHighlight(id: string | null): void {
    this.pathDrop.setPathHighlight(id);
  }

  /**
   * Inserts paths into a terminal (bracketed paste, no Enter) or at a scratch pad's caret, then
   * shows the target. `baseRoot` undefined makes paths relative to the target terminal's repo.
   */
  async insertPaths(targetId: string, paths: string[], baseRoot?: string | null): Promise<void> {
    await this.pathDrop.insertPaths(targetId, paths, baseRoot);
  }

  /** Drops WebGL and leaves the host to be detached by the next render. */
  private markCollapsed(id: string): void {
    this.store.setCollapsed(id, true);
    if (this.findBar.isOpenOn(this.terminal(id))) this.findBar.close(false);
    this.hosts.get(id)?.classList.remove('focused');
    this.paneViews.get(id)?.setExpanded(false);
  }

  private paneChanged(id: string): void {
    this.status.refresh(id);
    this.notify();
  }

  private terminal(id: string): TerminalPane | undefined {
    const pane = this.paneViews.get(id);
    return pane instanceof TerminalPane ? pane : undefined;
  }

  private scratch(id: string): ScratchPane | undefined {
    const pane = this.paneViews.get(id);
    return pane instanceof ScratchPane ? pane : undefined;
  }

  /** A pane whose text is lost on close: a scratch pad or a Database pane's query. */
  private pad(id: string): ScratchPane | DatabasePane | undefined {
    const pane = this.paneViews.get(id);
    return pane instanceof ScratchPane || pane instanceof DatabasePane ? pane : undefined;
  }

  /** What the Accounts tab treats as known repos: resolved Ship pane hosts and terminal folders. */
  knownForgeSources(): { hosts: { provider: ProviderKind; host: string }[]; dirs: string[]; repos: string[] } {
    return forgeSourcesOf(this.paneViews.values());
  }

  /** The focused pane's folder, else that of the active tab's most recent terminal. */
  private folderForNew(): string | undefined {
    return this.paneViews.get(this.store.focusedId)?.folder ?? this.recentTerminalCwd(this.store.active);
  }

  private recentTerminalCwd(tab: TabState): string | undefined {
    const id = recentTerminal(this.focusOrder, tab.panes, (p) => this.terminal(p) !== undefined);
    return (id && this.terminal(id)?.cwd) || undefined;
  }

  private paneSettings(): Settings {
    const settings = this.config.settings;
    return settings.font.size === this.fontSize ? settings : { ...settings, font: { ...settings.font, size: this.fontSize } };
  }

  /** Every terminal pane with its id, for matching a hook to its session. */
  private *terminalEntries(): Iterable<[string, TerminalPane]> {
    for (const [id, pane] of this.paneViews) if (pane instanceof TerminalPane) yield [id, pane];
  }

  /** The focused pane's cell size for layout checks; its padY already holds the in-flow strip. */
  private layoutCell(): CellSize | null {
    return this.paneViews.get(this.store.focusedId)?.cellSize() ?? null;
  }

  /** Click focus lands here; it must not re-render, since moving hosts blurs the textarea. */
  private setFocused(id: string): void {
    if (!this.store.active.panes.includes(id)) return;
    const changed = this.store.focusedId !== id;
    this.store.focusedId = id;
    for (const [hid, host] of this.hosts) host.classList.toggle('focused', hid === id);
    if (changed) {
      this.syncFindBar();
      this.notify();
    }
  }

  /**
   * Every focus, expand, dock, open, and close change notifies, so the newly seen pane's
   * attention clears, the focus order advances, and pads learn whether their tab can take a Send.
   */
  private notify(): void {
    this.attention.clearIfSeen(this.store.focusedId);
    this.clearDoneIfSeen();
    this.tabView.syncZoomButtons();
    if (this.store.focusedId) this.focusOrder = touch(this.focusOrder, this.store.focusedId);
    if (!this.walking && this.walkAt !== null && this.store.focusedId !== this.walkFocus) this.walkAt = null;
    this.feedNeedsYou();
    for (const [id, pane] of this.paneViews) {
      if (!(pane instanceof ScratchPane)) continue;
      const tab = this.store.tabOf(id);
      pane.setCanSend(tab !== null && tab.panes.some((p) => this.terminal(p) !== undefined));
    }
    this.backgroundTabs?.sync();
    for (const cb of [...this.listeners]) cb();
  }

  /**
   * Design 4.28: sends every tab's waiting, done, and failed terminals to Needs you, in tab order
   * and then reading order, so rows of the same age keep the order of the screen.
   */
  private feedNeedsYou(): void {
    const items: TerminalItem[] = [];
    for (const tab of this.store.state.tabs) {
      for (const paneId of [...(tab.tree ? leaves(tab.tree) : []), ...tab.collapsed]) {
        if (!this.terminal(paneId)) continue;
        const { status, changedAt } = this.status.resolved(paneId);
        if (status !== 'waiting' && status !== 'done' && status !== 'failed') continue;
        const reason = status === 'waiting' ? this.status.waitingReason(paneId) : '';
        items.push({ kind: 'terminal', paneId, tabId: tab.id, title: this.status.title(paneId), status, reason, since: changedAt });
      }
    }
    const feed = JSON.stringify(items);
    if (feed === this.needsFeed) return;
    this.needsFeed = feed;
    needsYouStore.setTerminals(items);
  }

  /** The pane being looked at (design 4.7): focused, expanded, in the active tab, in a focused window. */
  private isSeen(id: string): boolean {
    return id === this.store.focusedId && !this.store.isCollapsed(id) && document.hasFocus();
  }

  /** Design 4.8: `done` lasts until the terminal is the one being looked at. */
  private clearDoneIfSeen(): boolean {
    const id = this.store.focusedId;
    if (!this.isSeen(id) || !this.sessions.clearDone(id)) return false;
    this.status.refresh(id);
    return true;
  }

  /** Design 4.2 Zoom: toggles the active tab's zoom on its focused pane. */
  private toggleZoom(): void {
    if (this.tabView.toggleZoom()) this.notify();
  }

  /** The find bar only lives on the focused pane; it closes when that pane closes or loses focus. */
  private syncFindBar(): void {
    if (!this.findBar.isOpenOn(this.terminal(this.store.focusedId))) this.findBar.close(false);
  }

  private containerRect(): Rect {
    const r = this.root.getBoundingClientRect();
    return { x: 0, y: 0, width: r.width, height: r.height };
  }

  private takeId(): string {
    return `p${this.nextId++}`;
  }

  private takeIdFor(kind: PaneKind): string {
    return kind === 'terminal' ? this.takeId() : `v${this.nextViewId++}`;
  }

  /** Disposes the pane and drops its per-pane state, deleting a pad's file; the caller updates the tabs. */
  private forgetPane(id: string): void {
    const pane = this.paneViews.get(id);
    this.containerShells.delete(id);
    this.paneNames.delete(id);
    this.cliOpened.delete(id);
    this.agentsAllowed.delete(id);
    this.launchCommands.delete(id);
    this.hosts.delete(id);
    this.status.forget(id);
    this.attention.forget(id);
    this.sessions.forget(id);
    this.paneRuns.delete(id);
    this.focusOrder = forget(this.focusOrder, id);
    this.paneViews.delete(id);
    // The save starts before dispose, so pending editor text still reaches the disk.
    if (pane instanceof FilesPane || pane instanceof SearchPane) void pane.flush();
    if (pane instanceof DatabasePane) {
      const { queryId } = pane;
      pane
        .cancelSave()
        .then(() => queryDelete(queryId))
        .catch((e: unknown) => console.warn('query delete failed:', e));
    }
    if (pane instanceof ScratchPane) {
      const { scratchId } = pane;
      pane
        .cancelSave()
        .then(() => scratchDelete(scratchId))
        .catch((e: unknown) => console.warn('scratch delete failed:', e));
    }
    pane?.dispose();
  }

  /** Leaves an empty workspace behind, so the save on close starts the next launch fresh. */
  private closeWindow(): void {
    this.store.reset();
    void invoke('close_window');
  }
}
