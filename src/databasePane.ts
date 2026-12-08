import { json } from '@codemirror/lang-json';
import { syntaxHighlighting } from '@codemirror/language';
import { EditorState as CmState } from '@codemirror/state';
import { EditorView, lineNumbers } from '@codemirror/view';
import './databasePane.css';
import { roleHighlighter } from './code/roles';
import { codeColorsMode } from './code/schemes';
import { ConnectionDialog } from './connectionDialog';
import { importFromRepo, openConnectionString } from './connectionProposal';
import { normalizeProposal, type NormalizedProposal } from './connectionProposalModel';
import type { Connection, Tag } from './connectionsModel';
import { connectionsStore } from './connectionsStore';
import {
  dbCancel,
  dbCell,
  dbDisconnect,
  dbFetchMore,
  dbHistory,
  dbHistoryClear,
  dbImportScan,
  dbRun,
  dbSchema,
  dbUseDatabase,
  queryLoad,
  querySave,
  type SchemaNode,
  type SessionInfo,
} from './databaseApi';
import { applyRunEvent, footerText, newRunState, toJsonView, type RunEvent, type RunState } from './databaseModel';
import { connectWithPrompt, PasswordDeclined } from './databasePaneConnect';
import { openExportMenu, type ExportSource } from './databasePaneExport';
import { filteredRows, ResultFilter } from './databasePaneFilter';
import {
  appendPlan,
  canExportAll,
  confirmOptionsFor,
  exportingText,
  databaseNames,
  databaseSwitch,
  fetchAllLimit,
  generatedStatement,
  insertTableName,
  schemaDatabaseArg,
} from './databasePaneModel';
import { DatabasePicker } from './databasePicker';
import { DatabaseSidebar } from './databaseSidebar';
import { DebouncedSaver } from './debouncedSaver';
import { lookup, type Action, type Keymap } from './keymap';
import type { CellSize } from './layout';
import { toFontFamily } from './pane';
import type { PaneView } from './paneView';
import { primaryName } from './platform';
import { QueryEditor } from './queryEditor';
import { wholeTarget } from './queryEditorModel';
import { QueryHistoryList } from './queryHistoryList';
import { ResultGrid } from './resultGrid';
import {
  bannerDismissed,
  bannerText,
  dismissBanner,
  fingerprint,
  unsavedCandidates,
} from './repoImportModel';
import { isScratchEmpty, newScratchId, SCRATCH_SAVE_DELAY_MS } from './scratchModel';
import type { Settings } from './settings';
import { dialectFor, type Dialect } from './sqlDialect';
import { textFieldOwns } from './textPaneKeys';
import { textZoom } from './textZoomStore';
import { RowViewer } from './rowViewer';
import { bandColor } from './titleStrip';
import { showToast } from './toast';
import { confirmationsFor } from './writeClassifier';
import { confirmWrites } from './writeConfirmDialog';
import { ZoomButtons } from './zoomButtons';

/** What a Database pane keeps in the saved workspace; results are never saved. */
export interface DatabasePaneState {
  connectionId: string | null;
  queryId: string;
  /** The editor's share of the editor and results height. */
  divider: number;
  /** The database picked in the toolbar, overriding the connection's own; null or absent for the connection's. */
  database?: string | null;
  /** Whether the user hid the schema tree. */
  treeCollapsed?: boolean;
  /** The schema tree's width in px, set by dragging its divider. */
  treeWidth?: number;
}

export interface DatabasePaneOptions {
  host: HTMLElement;
  paneId: string;
  settings: Settings;
  /** Whether the pane starts on screen; a restored connection opens when it is first shown. */
  expanded: boolean;
  keymap: () => Keymap;
  dispatch: (action: Action) => boolean;
  onFocus: () => void;
  /** The connection, divider, query id, or title changed. */
  onChange: () => void;
  restore?: Partial<DatabasePaneState>;
  /** An unsaved connection (a discovered server): the connection dialog opens prefilled with it when the pane is first shown. */
  draft?: Connection;
  /** The open repo's folder, or null with none; Import from repo and the unsaved-connections banner scan it. */
  repoRoot: () => string | null;
  /** A new pane's query text (`bb db open`), in place of an empty editor. */
  initialSql?: string;
  /** Runs `initialSql` once the pane is first shown and its connection known, asking for a password if it needs one. */
  runOnOpen?: boolean;
}

const DIVIDER_MIN = 0.15;
const DIVIDER_MAX = 0.85;
const DEFAULT_DIVIDER = 0.45;
const NO_CONNECTION = '';
const TAG_ORDER: Tag[] = ['prod', 'test', 'dev', 'none'];
const TAG_LABELS: Record<Tag, string> = { prod: 'Production', test: 'Test', dev: 'Development', none: 'Other' };

interface ResultTab {
  index: number;
  button: HTMLButtonElement;
  grid: ResultGrid;
  json: EditorView | null;
  /** Rows arrived since the JSON view was last drawn. */
  jsonStale: boolean;
  mode: 'grid' | 'json';
  /** The Filter rows text, kept per tab and shown again when the tab is. */
  filter: string;
}

type Shown = { kind: 'result'; index: number } | { kind: 'messages' };

function clampDivider(v: unknown): number {
  return typeof v === 'number' && Number.isFinite(v) ? Math.min(DIVIDER_MAX, Math.max(DIVIDER_MIN, v)) : DEFAULT_DIVIDER;
}

function elapsedText(ms: number): string {
  return ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1)} s`;
}

function lockIcon(): SVGSVGElement {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 16 16');
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '1.4');
  svg.setAttribute('aria-hidden', 'true');
  const body = document.createElementNS(ns, 'rect');
  for (const [k, v] of Object.entries({ x: '3', y: '7', width: '10', height: '7', rx: '1.5' })) body.setAttribute(k, v);
  const shackle = document.createElementNS(ns, 'path');
  shackle.setAttribute('d', 'M5 7V5a3 3 0 0 1 6 0v2');
  svg.append(body, shackle);
  return svg;
}

const jsonTheme = EditorView.theme({
  '&': { flex: '1 1 auto', minWidth: '0', minHeight: '0', backgroundColor: 'transparent', color: 'var(--content-fg)' },
  '&.cm-focused': { outline: 'none' },
  '.cm-scroller': { fontFamily: 'inherit', lineHeight: 'normal' },
  '.cm-content ::selection': { backgroundColor: 'color-mix(in srgb, var(--accent) 50%, transparent)' },
  '.cm-gutters': { backgroundColor: 'rgba(0, 0, 0, 0.25)', color: 'var(--content-faint)', border: 'none' },
});

/**
 * A database connection with a query editor over its results (docs/design/database.md section
 * 4.33). The pane holds one session in the core, so temp tables and transactions carry across
 * runs; the title strip is the factory's, fed through `title()` and `band()`.
 */
export class DatabasePane implements PaneView {
  readonly kind = 'database';
  readonly paneId: string;
  readonly folder = null;
  readonly queryId: string;
  private readonly opts: DatabasePaneOptions;
  private readonly host: HTMLElement;
  private readonly body: HTMLElement;
  private readonly banner: HTMLElement;
  private readonly picker: HTMLSelectElement;
  private readonly editBtn: HTMLButtonElement;
  private readonly connectBtn: HTMLButtonElement;
  private readonly runBtn: HTMLButtonElement;
  private readonly cancelBtn: HTMLButtonElement;
  private readonly historyBtn: HTMLButtonElement;
  private readonly txn: HTMLElement;
  private readonly lock: HTMLElement;
  private readonly split: HTMLElement;
  private readonly editorBox: HTMLElement;
  private readonly tabsBar: HTMLElement;
  private readonly modeBtns: { grid: HTMLButtonElement; json: HTMLButtonElement; box: HTMLElement };
  private readonly filter: ResultFilter;
  private readonly panels: HTMLElement;
  private readonly messagesTab: HTMLButtonElement;
  private readonly messagesPanel: HTMLElement;
  private readonly footerTextEl: HTMLElement;
  private readonly fetchMoreBtn: HTMLButtonElement;
  private readonly fetchAllBtn: HTMLButtonElement;
  private readonly exportBtn: HTMLButtonElement;
  private readonly clearBtn: HTMLButtonElement;
  private readonly editor: QueryEditor;
  private readonly sidebar: DatabaseSidebar;
  private readonly dbPicker: DatabasePicker;
  private readonly saver: DebouncedSaver<string>;
  private settings: Settings;
  private connectionId: string | null;
  private divider: number;
  /** The toolbar's database choice, passed to every connect; null for the connection's own. */
  private database: string | null;
  private dialect: Dialect = 'sqlite';
  /** The connection whose tree is loaded, so a reconnect keeps the tree and another connection clears it. */
  private treeConnectionId: string | null = null;
  private draft: Connection | null;
  private session: SessionInfo | null = null;
  private connecting = false;
  /** The write confirmation is open; no other run starts meanwhile. */
  private confirming = false;
  private storeLoaded = false;
  private shown = false;
  private autoConnect: boolean;
  /** Bumped by every run and connect, so a superseded one's events and replies are ignored. */
  private runGen = 0;
  private runId: string | null = null;
  private running = false;
  private fetching = false;
  /** Save all rows to file is draining the result's cursor; the rows written so far show in the footer. */
  private exporting = false;
  private exportRows = 0;
  private exportIndex = 0;
  private cancelPending = false;
  private runStart = 0;
  private state: RunState = newRunState();
  private elapsedMs: number | null = null;
  private tabs: ResultTab[] = [];
  private current: Shown = { kind: 'messages' };
  private textLoaded = false;
  private edited = false;
  private runOnOpen: boolean;
  private saveCancelled = false;
  private jsonColored = true;
  /** The results' zoom, which every grid, the JSON view, and Messages share. */
  private resultsZoom = 1;
  private disposed = false;
  private history: QueryHistoryList | null = null;
  private rowViewer: RowViewer | null = null;
  /** The unsaved-connections check runs once, when the pane is first shown with the saved list in. */
  private repoChecked = false;
  private readonly listeners: Array<() => void> = [];
  private readonly unsubscribe: () => void;

  constructor(opts: DatabasePaneOptions) {
    this.opts = opts;
    this.host = opts.host;
    this.paneId = opts.paneId;
    this.settings = opts.settings;
    this.queryId = opts.restore?.queryId ?? newScratchId();
    this.connectionId = opts.restore?.connectionId ?? null;
    this.divider = clampDivider(opts.restore?.divider);
    this.database = typeof opts.restore?.database === 'string' && opts.restore.database ? opts.restore.database : null;
    this.draft = opts.draft ?? null;
    this.autoConnect = this.connectionId !== null;
    this.runOnOpen = opts.runOnOpen === true && !!opts.initialSql;

    this.host.style.display = 'flex';
    this.host.style.flexDirection = 'column';
    this.body = document.createElement('div');
    this.body.className = 'pane-body db-body';
    this.body.tabIndex = -1;

    const bar = document.createElement('div');
    bar.className = 'db-bar';
    this.picker = document.createElement('select');
    this.picker.className = 'db-picker';
    this.picker.title = 'Connection';
    const newBtn = this.button('New', 'New connection', () => void this.newConnection());
    const importBtn = this.button('Import from repo', 'Find connection strings in the open repo (appsettings, user secrets, .env)', () => void this.importFromRepo());
    this.editBtn = this.button('Edit', 'Edit this connection', () => void this.editConnection());
    this.connectBtn = this.button('Connect', 'Connect', () => void this.toggleConnect());
    this.runBtn = this.button('Run', `Run the whole editor (${primaryName()}+Shift+Enter); ${primaryName()}+Enter or F5 runs the statement at the cursor`, () => this.runAll());
    this.cancelBtn = this.button('Cancel', 'Cancel the running query (Esc)', () => this.cancel());
    this.historyBtn = this.button('History', 'Past queries on this connection, from this pane and bb db query', () => this.toggleHistory());
    this.txn = document.createElement('span');
    this.txn.className = 'db-txn';
    this.txn.textContent = 'In transaction';
    this.txn.title = 'A transaction is open on this session';
    this.lock = document.createElement('span');
    this.lock.className = 'db-lock';
    this.lock.title = 'Read-only, enforced by the database';
    this.lock.append(lockIcon());
    this.dbPicker = new DatabasePicker((name) => void this.switchDatabase(name));
    bar.append(this.picker, this.dbPicker.element, newBtn, importBtn, this.editBtn, this.connectBtn, this.runBtn, this.cancelBtn, this.historyBtn, this.txn, this.lock);

    this.split = document.createElement('div');
    this.split.className = 'db-split';
    this.editorBox = document.createElement('div');
    this.editorBox.className = 'db-editor';
    const handle = document.createElement('div');
    handle.className = 'db-divider';
    handle.title = 'Drag to resize';

    const results = document.createElement('div');
    results.className = 'db-results';
    const head = document.createElement('div');
    head.className = 'db-results-head';
    this.tabsBar = document.createElement('div');
    this.tabsBar.className = 'db-tabs';
    this.messagesTab = this.tabButton('Messages', () => this.show({ kind: 'messages' }));
    this.tabsBar.append(this.messagesTab);
    const modeBox = document.createElement('div');
    modeBox.className = 'db-mode';
    this.modeBtns = {
      grid: this.tabButton('Grid', () => this.setMode('grid')),
      json: this.tabButton('JSON', () => this.setMode('json')),
      box: modeBox,
    };
    modeBox.append(this.modeBtns.grid, this.modeBtns.json);
    this.filter = new ResultFilter({
      onChange: (text) => this.setFilter(text),
      onLeave: () => this.currentTab()?.grid.focus(),
    });
    this.panels = document.createElement('div');
    this.panels.className = 'db-panels';
    const zoom = new ZoomButtons('db-btn db-zoom-btn', 'databaseResults', textZoom('databaseResults'), (z) => {
      this.resultsZoom = z;
      results.style.setProperty('--db-zoom', String(z));
      for (const tab of this.tabs) tab.grid.setZoom(z);
    }, this.panels);
    this.clearBtn = this.button('×', 'Clear the results and messages', () => this.clearResults());
    this.clearBtn.classList.add('db-clear-btn');
    this.clearBtn.setAttribute('aria-label', 'Clear results');
    head.append(this.tabsBar, this.filter.input, modeBox, zoom.el, this.clearBtn);
    this.messagesPanel = document.createElement('div');
    this.messagesPanel.className = 'db-messages';
    this.messagesPanel.tabIndex = 0;
    this.panels.append(this.messagesPanel);
    const footer = document.createElement('div');
    footer.className = 'db-footer';
    this.footerTextEl = document.createElement('span');
    this.footerTextEl.className = 'db-footer-text';
    this.fetchMoreBtn = this.button('Fetch more', 'Fetch the next rows of this result', () => this.fetchMore(false));
    this.fetchAllBtn = this.button('Fetch all', 'Fetch the rest of this result, up to database.maxRows rows', () => this.fetchMore(true));
    this.exportBtn = this.button('Export', 'Copy or save this result as CSV, JSON, Markdown, or SQL INSERT', () =>
      openExportMenu(this.exportBtn, () => this.exportSource(), {
        begin: (resultIndex) => this.beginExportAll(resultIndex),
        progress: (rows) => this.exportAllProgress(rows),
        end: (closed) => this.endExportAll(closed),
      }),
    );
    footer.append(this.footerTextEl, this.fetchMoreBtn, this.fetchAllBtn, this.exportBtn);
    results.append(head, this.panels, footer);

    this.editor = new QueryEditor({
      text: opts.initialSql ?? '',
      settings: opts.settings,
      keymap: opts.keymap,
      dispatch: opts.dispatch,
      onRun: (sql, start) => void this.run(sql, start),
      onCancel: () => this.cancel(),
      onChange: () => {
        this.edited = true;
        this.saver.schedule();
      },
    });
    this.editorBox.append(this.editor.el);
    this.split.append(this.editorBox, handle, results);
    this.sidebar = new DatabaseSidebar({
      collapsed: opts.restore?.treeCollapsed === true,
      ...(opts.restore?.treeWidth !== undefined && { width: opts.restore.treeWidth }),
      dialect: this.dialect,
      load: (path) => this.loadSchema(path),
      onInsert: (text) => {
        this.editor.insert(text);
        this.editor.focus();
      },
      onRun: (sql) => this.runGenerated(sql),
      onError: (message) => showToast(message),
      onSchemaChange: () => this.editor.setSchema(this.sidebar.tree.loadedSchema()),
      onCollapsedChange: () => opts.onChange(),
      onWidthChange: () => opts.onChange(),
    });
    bar.prepend(this.sidebar.toggle);
    const main = document.createElement('div');
    main.className = 'db-main';
    main.append(this.sidebar.element, this.sidebar.divider, this.split);
    this.banner = document.createElement('div');
    this.banner.className = 'db-banner';
    this.banner.hidden = true;
    this.body.append(bar, this.banner, main);
    this.host.appendChild(this.body);
    this.applyDivider();

    this.saver = new DebouncedSaver(
      () => this.editor.getText(),
      (text) => (this.saveCancelled || !this.textLoaded ? Promise.resolve() : querySave(this.queryId, text)),
      SCRATCH_SAVE_DELAY_MS,
    );

    this.listen(this.picker, 'change', () => void this.pick(this.picker.value || null));
    this.listen(handle, 'pointerdown', (e) => this.dragDivider(e as PointerEvent, handle));
    this.listen(this.host, 'focusin', () => opts.onFocus());
    this.listen(this.host, 'keydown', (e) => this.onKeyDown(e as KeyboardEvent));
    this.unsubscribe = connectionsStore.onChange(() => this.connectionsChanged());

    this.loadText(opts.restore?.queryId !== undefined);
    // Text given at construction is no edit, but it is the query to keep.
    if (opts.initialSql) this.saver.schedule();
    void connectionsStore.load().then(() => {
      if (this.disposed) return;
      this.storeLoaded = true;
      this.connectionsChanged();
      this.maybeAutoConnect();
      void this.checkRepo();
    });

    this.sidebar.observe(this.body);
    this.applyDialect();
    this.renderPicker();
    this.renderToolbar();
    this.applySettings(opts.settings);
    this.setExpanded(opts.expanded);
  }

  /** The connection's name, or "Database" with none. */
  title(): string {
    return this.connection()?.name ?? 'Database';
  }

  /** The title strip's band color for the connection's tag or color; null for none. */
  band(): string | null {
    const conn = this.connection();
    return conn ? bandColor(conn.tag, conn.color) : null;
  }

  /**
   * Whether closing loses no query. A pad whose file has not loaded counts as non-empty, since the
   * editor shows nothing yet while the file may hold text.
   */
  isEmpty(): boolean {
    return this.textLoaded && isScratchEmpty(this.editor.getText());
  }

  savedState(): DatabasePaneState {
    return {
      connectionId: this.connectionId,
      queryId: this.queryId,
      divider: this.divider,
      database: this.database,
      treeCollapsed: this.sidebar.collapsed,
      treeWidth: this.sidebar.width,
    };
  }

  /** Selects a saved connection and connects, as picking it does (a dropped or discovered SQLite file). */
  useConnection(connectionId: string): void {
    if (this.disposed) return;
    if (connectionId !== this.connectionId) void this.pick(connectionId);
    else if (!this.session && !this.connecting) void this.connect();
  }

  /** Saves pending editor text now. */
  async flush(): Promise<void> {
    try {
      await this.saver.flush();
    } catch (e) {
      showToast(`Could not save the query: ${e}`);
    }
  }

  /** Stops saving, for a pane whose query file is being deleted; resolves once no save can recreate it. */
  cancelSave(): Promise<void> {
    this.saveCancelled = true;
    return this.saver.cancel();
  }

  focus(): void {
    this.editor.focus();
  }

  setExpanded(expanded: boolean): void {
    if (!expanded || this.disposed) return;
    this.shown = true;
    const draft = this.draft;
    this.draft = null;
    if (draft) void this.openDraft(draft);
    this.maybeAutoConnect();
    void this.checkRepo();
  }

  applySettings(settings: Settings): void {
    this.settings = settings;
    this.editor.applySettings(settings);
    this.panels.style.fontFamily = toFontFamily(settings.font.family);
    this.panels.style.fontSize = `${settings.font.size}px`;
    const colored = codeColorsMode(settings.codeColors.scheme) !== 'plain';
    for (const tab of this.tabs) {
      if (tab.json) {
        tab.json.destroy();
        tab.json = null;
        tab.jsonStale = true;
      }
    }
    this.jsonColored = colored;
    this.renderResults();
  }

  cellSize(): CellSize {
    const probe = document.createElement('span');
    probe.textContent = 'M'.repeat(10);
    probe.style.cssText = 'position: absolute; visibility: hidden; white-space: pre;';
    probe.style.fontFamily = toFontFamily(this.settings.font.family);
    probe.style.fontSize = `${this.settings.font.size}px`;
    this.body.appendChild(probe);
    const width = probe.getBoundingClientRect().width / 10;
    const height = probe.getBoundingClientRect().height || this.settings.font.size * 1.2;
    probe.remove();
    return {
      width,
      height,
      padX: Math.max(0, this.host.offsetWidth - this.body.clientWidth) + 1,
      padY: Math.max(0, this.host.offsetHeight - this.body.clientHeight) + 1,
    };
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.runGen++;
    this.unsubscribe();
    for (const off of this.listeners) off();
    this.listeners.length = 0;
    this.history?.close();
    void this.saver.flush().catch(() => undefined);
    void dbDisconnect(this.paneId).catch(() => undefined);
    this.clearTabs();
    this.sidebar.dispose();
    this.editor.dispose();
    this.body.remove();
  }

  // ---- Connection --------------------------------------------------------------------------

  private connection(): Connection | undefined {
    return this.connectionId ? connectionsStore.get(this.connectionId) : undefined;
  }

  private connectionsChanged(): void {
    if (this.disposed) return;
    this.applyDialect();
    this.renderPicker();
    this.renderToolbar();
    this.opts.onChange();
  }

  /** The editor, tree, and classifier follow the connection's engine; another engine clears the tree. */
  private applyDialect(): void {
    const dialect = dialectFor(this.connection()?.engine ?? 'sqlite');
    this.editor.setDialect(dialect);
    if (dialect === this.dialect) return;
    this.dialect = dialect;
    this.sidebar.tree.setDialect(dialect);
    this.resetTree();
  }

  private resetTree(): void {
    this.treeConnectionId = null;
    this.sidebar.tree.clear();
    this.dbPicker.clear();
  }

  private maybeAutoConnect(): void {
    if (!this.autoConnect || !this.shown || !this.storeLoaded) return;
    this.autoConnect = false;
    if (!this.connection()) return;
    if (this.runOnOpen) {
      // Someone asked to see these results, so run (which connects) may ask for a password.
      this.runOnOpen = false;
      this.runAll();
      return;
    }
    // Quiet: a password the core remembers from earlier still connects, but nothing is asked.
    void this.connect(false);
  }

  private async pick(id: string | null): Promise<void> {
    if (id === this.connectionId) return;
    this.autoConnect = false;
    const wasConnected = this.session !== null;
    this.dropSession();
    this.history?.close();
    this.connectionId = id;
    this.database = null;
    this.resetTree();
    this.applyDialect();
    this.renderPicker();
    this.renderToolbar();
    this.opts.onChange();
    if (wasConnected) await dbDisconnect(this.paneId).catch(() => undefined);
    if (this.connection()) await this.connect();
  }

  private async newConnection(): Promise<void> {
    const conn = await new ConnectionDialog().open(null, connectionsStore, openConnectionString);
    if (conn && !this.disposed) {
      this.renderPicker();
      await this.pick(conn.id);
      this.renderPicker();
    }
  }

  /** The dialog prefilled with a discovered connection; saving it selects and connects it. */
  private async openDraft(draft: Connection): Promise<void> {
    // openDraft checks the draft's id against the saved ones, so the list must be in.
    await connectionsStore.load();
    if (this.disposed) return;
    const saved = await new ConnectionDialog().openDraft(draft);
    if (saved && !this.disposed) this.useConnection(saved.id);
  }

  /** Scans the open repo with each candidate's password held by the core, and lists them. */
  private async importFromRepo(): Promise<void> {
    const root = this.opts.repoRoot();
    if (!root) {
      showToast('Open a repo in this tab to import its connection strings.');
      return;
    }
    try {
      await importFromRepo(root);
    } catch (e) {
      showToast(`Could not scan ${root}: ${e}`);
    }
  }

  /**
   * The slim banner for connection strings in the open repo that are not saved. The scan holds
   * nothing in the core, and nothing opens unprompted; Review is what asks for the passwords.
   */
  private async checkRepo(): Promise<void> {
    if (this.repoChecked || !this.shown || !this.storeLoaded || this.disposed) return;
    this.repoChecked = true;
    await this.refreshBanner();
  }

  private async refreshBanner(): Promise<void> {
    const root = this.opts.repoRoot();
    this.banner.hidden = true;
    if (!root) return;
    let wire;
    try {
      wire = await dbImportScan(root, false);
    } catch (e) {
      // Outside Tauri, or a folder the scan cannot read: no banner.
      console.warn('repo connection scan unavailable:', e);
      return;
    }
    if (this.disposed) return;
    const found: NormalizedProposal[] = [];
    for (const w of wire) {
      const p = normalizeProposal(w);
      if (p) found.push(p);
    }
    const unsaved = unsavedCandidates(found, connectionsStore.list());
    if (unsaved.length === 0) return;
    const prints = fingerprint(unsaved);
    if (bannerDismissed(root, prints)) return;
    this.showBanner(root, unsaved.length, prints);
  }

  private showBanner(root: string, count: number, prints: string): void {
    const text = document.createElement('span');
    text.className = 'db-banner-text';
    text.textContent = bannerText(count, root);
    const review = this.button('Review', 'List them to add or update', () => void this.reviewBanner(root));
    const dismiss = this.button('Dismiss', 'Hide this until the unsaved set changes', () => {
      dismissBanner(root, prints);
      this.banner.hidden = true;
    });
    this.banner.replaceChildren(text, review, dismiss);
    this.banner.hidden = false;
  }

  /** Review lists the candidates, then checks again: what was saved no longer counts. */
  private async reviewBanner(root: string): Promise<void> {
    this.banner.hidden = true;
    try {
      await importFromRepo(root);
    } catch (e) {
      showToast(`Could not scan ${root}: ${e}`);
    }
    if (!this.disposed) await this.refreshBanner();
  }

  private async editConnection(): Promise<void> {
    const conn = this.connection();
    if (!conn) return;
    const saved = await new ConnectionDialog().open(conn);
    if (this.disposed) return;
    if (!saved && !connectionsStore.get(conn.id)) {
      // Removed from the dialog: drop the session rather than stay on a connection that is gone.
      await this.pick(null);
      return;
    }
    if (saved) {
      this.connectionsChanged();
      if (this.session) this.message('Reconnect for the changes to take effect.');
    }
  }

  private async toggleConnect(): Promise<void> {
    if (this.session) {
      this.dropSession();
      this.renderToolbar();
      await dbDisconnect(this.paneId).catch((e: unknown) => this.message(`Could not disconnect: ${e}`, true));
      this.message('Disconnected.');
    } else {
      await this.connect();
    }
  }

  /**
   * True once connected. With `prompt`, a missing or refused password opens the password prompt;
   * without it (a restored pane), the pane stays unconnected and says Connect will ask.
   */
  private async connect(prompt = true): Promise<boolean> {
    const conn = this.connection();
    if (!conn || this.connecting) return false;
    this.connecting = true;
    const gen = ++this.runGen;
    this.renderToolbar();
    const database = conn.engine === 'sqlite' ? null : this.database;
    try {
      const info = await connectWithPrompt({
        paneId: this.paneId,
        conn,
        database,
        prompt,
        isCurrent: () => gen === this.runGen && !this.disposed,
      });
      if (gen !== this.runGen || this.disposed) return false;
      this.session = info;
      const where = info.database ? `${info.database}, ` : '';
      this.message(`Connected to ${conn.name} (${where}${info.serverVersion}).`);
      this.afterConnect(conn, info);
      return true;
    } catch (e) {
      if (gen !== this.runGen || this.disposed) return false;
      if (e instanceof PasswordDeclined) {
        this.message(prompt ? 'Not connected: no password was given.' : `${conn.name} needs a password; Connect asks for it.`);
        return false;
      }
      this.message(`Could not connect to ${conn.name}: ${e}`, true);
      if (database !== null) {
        // A picked database that is gone would fail every connect; the next one uses the connection's own.
        this.database = null;
        this.opts.onChange();
        this.message(`Connect again to use the connection's own database instead of ${database}.`);
      }
      this.show({ kind: 'messages' });
      return false;
    } finally {
      if (gen === this.runGen) {
        this.connecting = false;
        this.renderToolbar();
      }
    }
  }

  private afterConnect(conn: Connection, info: SessionInfo): void {
    const current = info.databases ? info.database || null : null;
    this.dbPicker.setCurrent(current);
    this.sidebar.tree.setActiveDatabase(current);
    if (this.treeConnectionId === conn.id) return;
    this.treeConnectionId = conn.id;
    void this.sidebar.tree.refresh();
  }

  /** One level of the tree, on the core's metadata session for the level's database, never the pane's. */
  private async loadSchema(path: string[]): Promise<SchemaNode[]> {
    const conn = this.connection();
    if (!conn) return [];
    const nodes = await dbSchema(conn.id, schemaDatabaseArg(conn.engine, path), path);
    if (path.length === 0 && conn.id === this.connectionId && conn.engine !== 'sqlite') {
      this.dbPicker.setNames(databaseNames(nodes));
    }
    return nodes;
  }

  /** The toolbar's database picker: Postgres reconnects with the override, SQL Server runs `USE`. */
  private async switchDatabase(name: string): Promise<void> {
    const conn = this.connection();
    const how = conn ? databaseSwitch(conn.engine) : null;
    if (!conn || !how || !this.session || this.running || this.fetching || this.exporting || this.connecting || this.confirming) {
      this.dbPicker.revert();
      return;
    }
    if (how === 'use') {
      const gen = this.runGen;
      try {
        await dbUseDatabase(this.paneId, name);
      } catch (e) {
        if (gen !== this.runGen) return;
        this.message(`Could not switch to ${name}: ${e}`, true);
        this.dbPicker.revert();
        return;
      }
      if (gen !== this.runGen || !this.session) return;
      this.database = name;
      this.session = { ...this.session, database: name };
      this.dbPicker.setCurrent(name);
      this.sidebar.tree.setActiveDatabase(name);
      this.message(`Switched to ${name}.`);
      this.opts.onChange();
      return;
    }
    this.database = name;
    this.dropSession();
    this.renderToolbar();
    this.opts.onChange();
    await dbDisconnect(this.paneId).catch(() => undefined);
    await this.connect();
  }

  /** Forgets the session and any run on it; the caller closes it in the core. */
  private dropSession(): void {
    this.runGen++;
    this.session = null;
    this.connecting = false;
    this.running = this.fetching = false;
    this.runId = null;
    this.editor.setRunning(false);
    this.dbPicker.setCurrent(null);
  }

  // ---- Running -----------------------------------------------------------------------------

  private runAll(): void {
    const target = wholeTarget(this.editor.getText());
    if (target) void this.run(target.sql, target.start);
  }

  private async run(sql: string, start: number): Promise<void> {
    if (this.running || this.fetching || this.exporting || this.connecting || this.confirming) return;
    const conn = this.connection();
    if (!conn || !(await this.confirmRun(conn, sql))) return;
    if (!this.session && !(await this.connect())) return;
    const gen = ++this.runGen;
    this.runId = null;
    this.cancelPending = false;
    this.running = true;
    this.runStart = start;
    this.state = newRunState();
    this.elapsedMs = null;
    this.clearTabs();
    this.messagesPanel.replaceChildren();
    this.current = { kind: 'messages' };
    this.editor.clearError();
    this.editor.setRunning(true);
    this.renderToolbar();
    this.renderResults();
    try {
      const id = await dbRun(this.paneId, sql, this.settings.database.rowLimit, (ev) => this.onEvent(gen, ev));
      if (gen !== this.runGen) return;
      this.runId = id;
      if (this.cancelPending && (this.running || this.fetching)) void dbCancel(id).catch(() => undefined);
      this.renderResults();
    } catch (e) {
      if (gen !== this.runGen) return;
      this.message(String(e), true);
      this.finish();
    }
  }

  /** True when nothing needs asking, or the user chose Run in the write confirmation. */
  private async confirmRun(conn: Connection, sql: string): Promise<boolean> {
    const statements = confirmationsFor(sql, dialectFor(conn.engine), confirmOptionsFor(conn, this.settings.database.confirmWrites));
    if (statements.length === 0) return true;
    this.confirming = true;
    this.renderToolbar();
    try {
      const ok = await confirmWrites({ connectionName: conn.name, tag: conn.tag, color: conn.color, statements });
      if (this.disposed || this.connectionId !== conn.id) return false;
      if (!ok) this.message('Not run: the write was not confirmed.');
      return ok;
    } finally {
      this.confirming = false;
      if (!this.disposed) this.renderToolbar();
    }
  }

  /** A query from the tree (Select top, Count rows): added to the editor on its own paragraph, then run. */
  private runGenerated(sql: string): void {
    const text = generatedStatement(sql);
    const plan = appendPlan(this.editor.getText(), text);
    this.editor.insert(plan.insert, { from: plan.from, to: plan.to });
    if (this.running || this.fetching || this.exporting || this.connecting || this.confirming) {
      showToast('A query is running; the new one was added to the editor');
      return;
    }
    void this.run(text, plan.start);
  }

  /** History is built per open, so it reads the connection (and its name) current at that moment. */
  private toggleHistory(): void {
    if (this.history?.isOpen) {
      this.history.close();
      return;
    }
    const conn = this.connection();
    if (!conn) return;
    this.history = new QueryHistoryList({
      anchor: this.historyBtn,
      connectionName: conn.name,
      load: () => dbHistory(conn.id),
      onPick: (sql) => this.insertFromHistory(sql),
      onClear: () => dbHistoryClear(conn.id),
    });
    this.history.open();
  }

  /** A past query goes on its own paragraph with the cursor at its end, not run. */
  private insertFromHistory(sql: string): void {
    const plan = appendPlan(this.editor.getText(), sql.trim());
    this.editor.insert(plan.insert, { from: plan.from, to: plan.to });
    this.editor.focus();
  }

  private cancel(): void {
    if (!this.running && !this.fetching && !this.exporting) return;
    if (this.runId) void dbCancel(this.runId).catch((e: unknown) => this.message(`Could not cancel: ${e}`, true));
    else this.cancelPending = true;
  }

  /** Fetch more reads `database.rowLimit` rows; Fetch all the rest, up to `database.maxRows` in all. */
  private fetchMore(all: boolean): void {
    if (this.current.kind !== 'result' || !this.runId || this.running || this.fetching || this.exporting) return;
    const index = this.current.index;
    const rowCount = this.state.results[index]?.rowCount ?? 0;
    const limit = all ? fetchAllLimit(this.settings.database.maxRows, rowCount) : this.settings.database.rowLimit;
    if (limit <= 0) return;
    const gen = this.runGen;
    this.fetching = true;
    this.cancelPending = false;
    this.elapsedMs = null;
    this.editor.setRunning(true);
    this.renderToolbar();
    this.renderResults();
    dbFetchMore(this.runId, index, limit).catch((e: unknown) => {
      if (gen !== this.runGen) return;
      this.message(String(e), true);
      this.finish();
    });
  }

  /** The shown result for Export; null while a run or fetch is going, since the core's copy is still growing. */
  private exportSource(): ExportSource | null {
    const tab = this.currentTab();
    const result = tab ? this.state.results[tab.index] : undefined;
    if (!tab || !result || !this.runId || this.running || this.fetching || this.exporting) return null;
    return {
      runId: this.runId,
      resultIndex: tab.index,
      rows: result.rowCount,
      table: insertTableName(this.sidebar.tree.lastBrowsed()),
      saveAll: canExportAll(result.more, result.rowCount, this.settings.database.maxRows),
    };
  }

  private beginExportAll(resultIndex: number): void {
    this.exporting = true;
    this.exportIndex = resultIndex;
    this.exportRows = 0;
    // So Esc in the editor reaches cancel() and the run keys do nothing, as for a run.
    this.editor.setRunning(true);
    this.renderToolbar();
    this.renderFooter();
  }

  private exportAllProgress(rows: number): void {
    if (this.disposed) return;
    this.exportRows = rows;
    this.renderFooter();
  }

  /** The core closes the cursor however the export ends, so the result has no more rows to fetch. */
  private endExportAll(closed: boolean): void {
    this.exporting = false;
    if (this.disposed) return;
    this.editor.setRunning(false);
    const result = this.state.results[this.exportIndex];
    if (closed && result) result.more = false;
    this.renderToolbar();
    this.renderFooter();
  }

  private onEvent(gen: number, ev: RunEvent): void {
    if (gen !== this.runGen || this.disposed) return;
    applyRunEvent(this.state, ev);
    switch (ev.type) {
      case 'resultStart':
        this.addTab(ev.resultIndex);
        if (this.current.kind === 'messages') this.show({ kind: 'result', index: ev.resultIndex });
        break;
      case 'rows': {
        const tab = this.tabs.find((t) => t.index === ev.resultIndex);
        if (!tab) break;
        tab.grid.appendRows(ev.rows);
        tab.jsonStale = true;
        this.renderFooter();
        break;
      }
      case 'resultEnd':
        if (this.current.kind === 'result' && this.current.index === ev.resultIndex) this.renderResults();
        else this.renderFooter();
        break;
      case 'message':
        this.message(ev.text);
        break;
      case 'error':
        this.message(ev.code ? `${ev.message} (${ev.code})` : ev.message, true);
        if (ev.offset !== null && this.running) this.editor.markError(ev.offset, this.runStart);
        if (this.tabs.length === 0) this.show({ kind: 'messages' });
        break;
      case 'done':
        this.elapsedMs = ev.elapsedMs;
        if (this.session) this.session = { ...this.session, inTransaction: ev.inTransaction };
        if (ev.cancelled) this.message('Query cancelled.', true);
        else if (this.running) this.message(`Finished in ${elapsedText(ev.elapsedMs)}.`);
        this.finish();
        break;
    }
  }

  private finish(): void {
    this.running = this.fetching = false;
    this.cancelPending = false;
    this.editor.setRunning(false);
    this.renderToolbar();
    this.renderResults();
  }

  // ---- Results -----------------------------------------------------------------------------

  private addTab(index: number): void {
    const result = this.state.results[index];
    if (!result || this.tabs.some((t) => t.index === index)) return;
    // loadCell reads the core's copy of this pane's last run, which this tab belongs to until the next run.
    const grid = new ResultGrid({
      loadCell: (r, c) => dbCell(this.paneId, index, r, c),
      zoom: this.resultsZoom,
      onRowView: (_source, displayRow) => this.openRowView(index, displayRow),
      onFind: () => this.filter.focus(),
    });
    grid.setResult({ columns: result.columns, rows: result.rows });
    grid.element.classList.add('db-panel');
    const tab: ResultTab = {
      index,
      button: this.tabButton(`Result ${index + 1}`, () => this.show({ kind: 'result', index })),
      grid,
      json: null,
      jsonStale: true,
      mode: 'grid',
      filter: '',
    };
    this.tabs.push(tab);
    this.tabs.sort((a, b) => a.index - b.index);
    this.tabsBar.replaceChildren(...this.tabs.map((t) => t.button), this.messagesTab);
    this.panels.append(grid.element);
    this.renderResults();
  }

  private clearTabs(): void {
    this.rowViewer?.close();
    for (const tab of this.tabs) {
      tab.grid.dispose();
      tab.json?.dom.remove();
      tab.json?.destroy();
    }
    this.tabs = [];
    this.tabsBar.replaceChildren(this.messagesTab);
  }

  /** Drops the last run's tabs and messages; the core keeps its copy until the next run replaces it. */
  private clearResults(): void {
    if (this.running || this.fetching || this.exporting) return;
    this.state = newRunState();
    this.elapsedMs = null;
    this.runId = null;
    this.clearTabs();
    this.messagesPanel.replaceChildren();
    this.current = { kind: 'messages' };
    this.editor.clearError();
    this.renderResults();
  }

  private show(which: Shown): void {
    this.rowViewer?.close();
    this.current = which;
    this.renderResults();
  }

  private setMode(mode: 'grid' | 'json'): void {
    const tab = this.currentTab();
    if (!tab || tab.mode === mode) return;
    tab.mode = mode;
    this.renderResults();
  }

  private setFilter(text: string): void {
    const tab = this.currentTab();
    if (!tab || tab.filter === text) return;
    tab.filter = text;
    tab.grid.setFilter(text);
    this.rowViewer?.close();
    if (tab.mode === 'json') this.drawJson(tab);
    else tab.jsonStale = true;
    this.renderFooter();
  }

  /** The viewer steps through the rows the grid displays (sorted and filtered) as they are when it opens. */
  private openRowView(index: number, displayRow: number): void {
    const tab = this.tabs.find((t) => t.index === index);
    const result = this.state.results[index];
    if (!tab || !result) return;
    const order = tab.grid.displayedSourceRows();
    this.rowViewer?.close();
    this.rowViewer = new RowViewer(
      result.columns,
      (i) => {
        const source = order[i];
        return source === undefined ? null : (result.rows[source] ?? null);
      },
      (i) => tab.grid.selectRow(i),
    );
    this.rowViewer.open(displayRow);
  }

  private currentTab(): ResultTab | undefined {
    const cur = this.current;
    return cur.kind === 'result' ? this.tabs.find((t) => t.index === cur.index) : undefined;
  }

  private renderResults(): void {
    if (this.disposed) return;
    const tab = this.currentTab();
    if (!tab && this.current.kind === 'result') this.current = { kind: 'messages' };
    this.messagesTab.classList.toggle('active', !tab);
    this.messagesPanel.hidden = !!tab;
    for (const t of this.tabs) {
      const active = t === tab;
      t.button.classList.toggle('active', active);
      t.grid.element.hidden = !(active && t.mode === 'grid');
      if (active && t.mode === 'json' && (!t.json || (t.jsonStale && this.state.results[t.index]?.ended))) {
        this.drawJson(t);
      }
      if (t.json) t.json.dom.hidden = !(active && t.mode === 'json');
    }
    this.modeBtns.box.hidden = !tab;
    this.filter.input.hidden = !tab;
    if (tab) {
      this.filter.set(tab.filter);
      this.modeBtns.grid.classList.toggle('active', tab.mode === 'grid');
      this.modeBtns.json.classList.toggle('active', tab.mode === 'json');
    }
    this.renderFooter();
  }

  /** Drawn on first showing, then redrawn only once the result ends: redrawing per 200-row batch would be quadratic. */
  private drawJson(tab: ResultTab): void {
    const result = this.state.results[tab.index];
    if (!result) return;
    const rows = filteredRows(result.rows, tab.filter);
    const text = JSON.stringify(toJsonView({ columns: result.columns, rows }), null, 2);
    tab.jsonStale = false;
    if (tab.json) {
      tab.json.dispatch({ changes: { from: 0, to: tab.json.state.doc.length, insert: text } });
      return;
    }
    tab.json = new EditorView({
      parent: this.panels,
      state: CmState.create({
        doc: text,
        extensions: [
          json(),
          CmState.readOnly.of(true),
          this.jsonColored ? syntaxHighlighting(roleHighlighter) : [],
          lineNumbers(),
          jsonTheme,
        ],
      }),
    });
    tab.json.dom.classList.add('db-panel', 'db-json');
  }

  private renderFooter(): void {
    const tab = this.currentTab();
    const result = tab ? this.state.results[tab.index] : undefined;
    const busy = this.running || this.fetching || this.exporting;
    if (this.exporting) {
      this.footerTextEl.textContent = exportingText(this.exportRows);
    } else if (result) {
      const shown = tab && tab.filter.trim() !== '' ? tab.grid.matchCount().shown : null;
      this.footerTextEl.textContent = footerText(result, busy ? null : this.elapsedMs, shown);
    } else if (busy) {
      this.footerTextEl.textContent = this.fetching ? 'Fetching…' : 'Running…';
    } else {
      this.footerTextEl.textContent = this.elapsedMs !== null ? elapsedText(this.elapsedMs) : '';
    }
    this.fetchMoreBtn.hidden = !result?.more;
    this.fetchMoreBtn.disabled = busy || !this.runId;
    const rest = result ? fetchAllLimit(this.settings.database.maxRows, result.rowCount) : 0;
    this.fetchAllBtn.hidden = !result?.more;
    this.fetchAllBtn.disabled = busy || !this.runId || rest <= 0;
    this.fetchAllBtn.title =
      rest > 0
        ? `Fetch the rest of this result, up to ${this.settings.database.maxRows.toLocaleString()} rows in all (database.maxRows)`
        : `This result holds database.maxRows (${this.settings.database.maxRows.toLocaleString()}) rows already`;
    this.exportBtn.hidden = !result;
    this.exportBtn.disabled = busy || !this.runId;
    this.clearBtn.hidden = busy || (this.tabs.length === 0 && this.messagesPanel.childElementCount === 0);
  }

  private message(text: string, error = false): void {
    const line = document.createElement('div');
    line.className = error ? 'db-message error' : 'db-message';
    line.textContent = text;
    this.messagesPanel.append(line);
    this.messagesPanel.scrollTop = this.messagesPanel.scrollHeight;
    this.renderFooter();
  }

  // ---- Toolbar and layout ------------------------------------------------------------------

  private renderPicker(): void {
    const list = connectionsStore.list();
    const options: HTMLElement[] = [];
    const none = document.createElement('option');
    none.value = NO_CONNECTION;
    none.textContent = this.connectionId && !this.connection() && this.storeLoaded ? 'Connection not found' : 'Choose a connection';
    options.push(none);
    for (const tag of TAG_ORDER) {
      const conns = list.filter((c) => c.tag === tag).sort((a, b) => a.name.localeCompare(b.name));
      if (conns.length === 0) continue;
      const group = document.createElement('optgroup');
      group.label = TAG_LABELS[tag];
      for (const c of conns) {
        const o = document.createElement('option');
        o.value = c.id;
        o.textContent = c.name;
        group.append(o);
      }
      options.push(group);
    }
    this.picker.replaceChildren(...options);
    this.picker.value = this.connection() ? (this.connectionId ?? NO_CONNECTION) : NO_CONNECTION;
  }

  private renderToolbar(): void {
    const conn = this.connection();
    const busy = this.running || this.fetching || this.exporting;
    this.picker.disabled = busy || this.connecting || this.confirming;
    this.dbPicker.element.disabled = busy || this.connecting || this.confirming;
    this.editBtn.disabled = !conn;
    this.connectBtn.textContent = this.session ? 'Disconnect' : this.connecting ? 'Connecting…' : 'Connect';
    this.connectBtn.title = this.session ? 'Close this session' : 'Open a session on this connection';
    this.connectBtn.disabled = !conn || this.connecting || busy || this.confirming;
    this.runBtn.disabled = !conn || busy || this.connecting || this.confirming;
    this.cancelBtn.disabled = !busy;
    this.historyBtn.disabled = !conn;
    this.txn.hidden = !this.session?.inTransaction;
    this.lock.hidden = !this.session?.readOnlyEnforced;
  }

  private applyDivider(): void {
    this.editorBox.style.flex = `0 0 ${this.divider * 100}%`;
  }

  private dragDivider(down: PointerEvent, handle: HTMLElement): void {
    if (down.button !== 0) return;
    down.preventDefault();
    handle.setPointerCapture(down.pointerId);
    handle.classList.add('dragging');
    const move = (e: PointerEvent) => {
      const rect = this.split.getBoundingClientRect();
      if (rect.height <= 0) return;
      this.divider = clampDivider((e.clientY - rect.top) / rect.height);
      this.applyDivider();
    };
    const end = () => {
      handle.removeEventListener('pointermove', move);
      handle.removeEventListener('pointerup', end);
      handle.removeEventListener('pointercancel', end);
      handle.classList.remove('dragging');
      this.opts.onChange();
    };
    handle.addEventListener('pointermove', move);
    handle.addEventListener('pointerup', end);
    handle.addEventListener('pointercancel', end);
  }

  private loadText(fromFile: boolean): void {
    if (!fromFile) {
      this.textLoaded = true;
      return;
    }
    queryLoad(this.queryId).then(
      (text) => {
        if (this.disposed) return;
        // Typing before the file arrived wins; the file would otherwise replace it.
        if (!this.edited) this.editor.setText(text);
        this.textLoaded = true;
        if (this.edited) this.saver.schedule();
      },
      (e: unknown) => {
        if (this.disposed) return;
        // Not marked loaded, so a failed read never lets a save overwrite the file with less.
        showToast(`Could not load the query: ${e}`);
      },
    );
  }

  private onKeyDown(e: KeyboardEvent): void {
    if (e.defaultPrevented || (e.target instanceof Node && this.editor.el.contains(e.target))) return;
    const action = lookup(this.opts.keymap(), e);
    if (!action) return;
    const t = e.target as HTMLElement | null;
    const editable = !!t && (t.isContentEditable || t instanceof HTMLInputElement || t instanceof HTMLSelectElement || t instanceof HTMLTextAreaElement);
    // Over a result, find focuses its row filter; other fields (the pickers, the schema filter) keep text-field behavior.
    if (action.type === 'find' && this.currentTab() && (!editable || t === this.filter.input)) {
      e.preventDefault();
      e.stopPropagation();
      this.filter.focus();
      return;
    }
    if (editable && textFieldOwns(action)) return;
    if (this.opts.dispatch(action)) {
      e.preventDefault();
      e.stopPropagation();
    }
  }

  private button(label: string, title: string, onClick: () => void): HTMLButtonElement {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'db-btn';
    b.textContent = label;
    b.title = title;
    b.addEventListener('click', onClick);
    return b;
  }

  private tabButton(label: string, onClick: () => void): HTMLButtonElement {
    const b = this.button(label, label, onClick);
    b.className = 'db-tab';
    return b;
  }

  private listen(target: EventTarget, type: string, fn: (e: Event) => void): void {
    target.addEventListener(type, fn);
    this.listeners.push(() => target.removeEventListener(type, fn));
  }
}
