import { json } from '@codemirror/lang-json';
import { syntaxHighlighting } from '@codemirror/language';
import { EditorState as CmState } from '@codemirror/state';
import { EditorView, lineNumbers } from '@codemirror/view';
import './databasePane.css';
import { roleHighlighter } from './code/roles';
import { codeColorsMode } from './code/schemes';
import { ConnectionDialog } from './connectionDialog';
import type { Connection, Tag } from './connectionsModel';
import { connectionsStore } from './connectionsStore';
import { dbCancel, dbCell, dbConnect, dbDisconnect, dbFetchMore, dbRun, queryLoad, querySave, type SessionInfo } from './databaseApi';
import { applyRunEvent, footerText, newRunState, toJsonView, type RunEvent, type RunState } from './databaseModel';
import { DebouncedSaver } from './debouncedSaver';
import { lookup, type Action, type Keymap } from './keymap';
import type { CellSize } from './layout';
import { toFontFamily } from './pane';
import type { PaneView } from './paneView';
import { primaryName } from './platform';
import { QueryEditor } from './queryEditor';
import { wholeTarget } from './queryEditorModel';
import { ResultGrid } from './resultGrid';
import { isScratchEmpty, newScratchId, SCRATCH_SAVE_DELAY_MS } from './scratchModel';
import type { Settings } from './settings';
import { textFieldOwns } from './textPaneKeys';
import { bandColor } from './titleStrip';
import { showToast } from './toast';

/** What a Database pane keeps in the saved workspace; results are never saved. */
export interface DatabasePaneState {
  connectionId: string | null;
  queryId: string;
  /** The editor's share of the editor and results height. */
  divider: number;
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
}

type Shown = { kind: 'result'; index: number } | { kind: 'messages' };

/** No prompt for a password: one the core stores or remembers, Windows sign-in, a token command, or none. */
function needsPrompt(conn: Connection): boolean {
  return conn.auth === 'password' && !conn.savePassword;
}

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
  private readonly picker: HTMLSelectElement;
  private readonly editBtn: HTMLButtonElement;
  private readonly connectBtn: HTMLButtonElement;
  private readonly runBtn: HTMLButtonElement;
  private readonly cancelBtn: HTMLButtonElement;
  private readonly txn: HTMLElement;
  private readonly lock: HTMLElement;
  private readonly split: HTMLElement;
  private readonly editorBox: HTMLElement;
  private readonly tabsBar: HTMLElement;
  private readonly modeBtns: { grid: HTMLButtonElement; json: HTMLButtonElement; box: HTMLElement };
  private readonly panels: HTMLElement;
  private readonly messagesTab: HTMLButtonElement;
  private readonly messagesPanel: HTMLElement;
  private readonly footerTextEl: HTMLElement;
  private readonly fetchMoreBtn: HTMLButtonElement;
  private readonly editor: QueryEditor;
  private readonly saver: DebouncedSaver<string>;
  private settings: Settings;
  private connectionId: string | null;
  private divider: number;
  private session: SessionInfo | null = null;
  private connecting = false;
  private storeLoaded = false;
  private shown = false;
  private autoConnect: boolean;
  /** Bumped by every run and connect, so a superseded one's events and replies are ignored. */
  private runGen = 0;
  private runId: string | null = null;
  private running = false;
  private fetching = false;
  private cancelPending = false;
  private runStart = 0;
  private state: RunState = newRunState();
  private elapsedMs: number | null = null;
  private tabs: ResultTab[] = [];
  private current: Shown = { kind: 'messages' };
  private textLoaded = false;
  private edited = false;
  private saveCancelled = false;
  private jsonColored = true;
  private disposed = false;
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
    this.autoConnect = this.connectionId !== null;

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
    this.editBtn = this.button('Edit', 'Edit this connection', () => void this.editConnection());
    this.connectBtn = this.button('Connect', 'Connect', () => void this.toggleConnect());
    this.runBtn = this.button('Run', `Run the whole editor (${primaryName()}+Shift+Enter); ${primaryName()}+Enter or F5 runs the statement at the cursor`, () => this.runAll());
    this.cancelBtn = this.button('Cancel', 'Cancel the running query (Esc)', () => this.cancel());
    this.txn = document.createElement('span');
    this.txn.className = 'db-txn';
    this.txn.textContent = 'In transaction';
    this.txn.title = 'A transaction is open on this session';
    this.lock = document.createElement('span');
    this.lock.className = 'db-lock';
    this.lock.title = 'Read-only, enforced by the database';
    this.lock.append(lockIcon());
    bar.append(this.picker, newBtn, this.editBtn, this.connectBtn, this.runBtn, this.cancelBtn, this.txn, this.lock);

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
    head.append(this.tabsBar, modeBox);
    this.panels = document.createElement('div');
    this.panels.className = 'db-panels';
    this.messagesPanel = document.createElement('div');
    this.messagesPanel.className = 'db-messages';
    this.messagesPanel.tabIndex = 0;
    this.panels.append(this.messagesPanel);
    const footer = document.createElement('div');
    footer.className = 'db-footer';
    this.footerTextEl = document.createElement('span');
    this.footerTextEl.className = 'db-footer-text';
    this.fetchMoreBtn = this.button('Fetch more', 'Fetch the next rows of this result', () => this.fetchMore());
    footer.append(this.footerTextEl, this.fetchMoreBtn);
    results.append(head, this.panels, footer);

    this.editor = new QueryEditor({
      text: '',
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
    this.body.append(bar, this.split);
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
    void connectionsStore.load().then(() => {
      if (this.disposed) return;
      this.storeLoaded = true;
      this.connectionsChanged();
      this.maybeAutoConnect();
    });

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
    return { connectionId: this.connectionId, queryId: this.queryId, divider: this.divider };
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
    this.maybeAutoConnect();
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
    void this.saver.flush().catch(() => undefined);
    void dbDisconnect(this.paneId).catch(() => undefined);
    this.clearTabs();
    this.editor.dispose();
    this.body.remove();
  }

  // ---- Connection --------------------------------------------------------------------------

  private connection(): Connection | undefined {
    return this.connectionId ? connectionsStore.get(this.connectionId) : undefined;
  }

  private connectionsChanged(): void {
    if (this.disposed) return;
    this.renderPicker();
    this.renderToolbar();
    this.opts.onChange();
  }

  private maybeAutoConnect(): void {
    if (!this.autoConnect || !this.shown || !this.storeLoaded) return;
    this.autoConnect = false;
    const conn = this.connection();
    if (conn && !needsPrompt(conn)) void this.connect();
  }

  private async pick(id: string | null): Promise<void> {
    if (id === this.connectionId) return;
    this.autoConnect = false;
    const wasConnected = this.session !== null;
    this.dropSession();
    this.connectionId = id;
    this.renderToolbar();
    this.opts.onChange();
    if (wasConnected) await dbDisconnect(this.paneId).catch(() => undefined);
    const conn = this.connection();
    if (conn && !needsPrompt(conn)) await this.connect();
  }

  private async newConnection(): Promise<void> {
    const conn = await new ConnectionDialog().open(null);
    if (conn && !this.disposed) {
      this.renderPicker();
      await this.pick(conn.id);
      this.renderPicker();
    }
  }

  private async editConnection(): Promise<void> {
    const conn = this.connection();
    if (!conn) return;
    const saved = await new ConnectionDialog().open(conn);
    if (saved && !this.disposed) {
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

  /** True once connected. A password connection without a saved password cannot prompt yet. */
  private async connect(): Promise<boolean> {
    const conn = this.connection();
    if (!conn || this.connecting) return false;
    this.connecting = true;
    const gen = ++this.runGen;
    this.renderToolbar();
    try {
      const info = await dbConnect(this.paneId, conn.id, null);
      if (gen !== this.runGen || this.disposed) return false;
      this.session = info;
      const where = info.database ? `${info.database}, ` : '';
      this.message(`Connected to ${conn.name} (${where}${info.serverVersion}).`);
      return true;
    } catch (e) {
      if (gen !== this.runGen || this.disposed) return false;
      this.message(`Could not connect to ${conn.name}: ${e}`, true);
      if (needsPrompt(conn)) this.message('Asking for a password is not supported yet; save the password with the connection.', true);
      this.show({ kind: 'messages' });
      return false;
    } finally {
      if (gen === this.runGen) {
        this.connecting = false;
        this.renderToolbar();
      }
    }
  }

  /** Forgets the session and any run on it; the caller closes it in the core. */
  private dropSession(): void {
    this.runGen++;
    this.session = null;
    this.connecting = false;
    this.running = this.fetching = false;
    this.runId = null;
    this.editor.setRunning(false);
  }

  // ---- Running -----------------------------------------------------------------------------

  private runAll(): void {
    const target = wholeTarget(this.editor.getText());
    if (target) void this.run(target.sql, target.start);
  }

  private async run(sql: string, start: number): Promise<void> {
    if (this.running || this.fetching || this.connecting) return;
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

  private cancel(): void {
    if (!this.running && !this.fetching) return;
    if (this.runId) void dbCancel(this.runId).catch((e: unknown) => this.message(`Could not cancel: ${e}`, true));
    else this.cancelPending = true;
  }

  private fetchMore(): void {
    if (this.current.kind !== 'result' || !this.runId || this.running || this.fetching) return;
    const index = this.current.index;
    const gen = this.runGen;
    this.fetching = true;
    this.cancelPending = false;
    this.elapsedMs = null;
    this.editor.setRunning(true);
    this.renderToolbar();
    this.renderResults();
    dbFetchMore(this.runId, index, this.settings.database.rowLimit).catch((e: unknown) => {
      if (gen !== this.runGen) return;
      this.message(String(e), true);
      this.finish();
    });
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
    const grid = new ResultGrid({ loadCell: (r, c) => dbCell(this.paneId, index, r, c) });
    grid.setResult({ columns: result.columns, rows: result.rows });
    grid.element.classList.add('db-panel');
    const tab: ResultTab = {
      index,
      button: this.tabButton(`Result ${index + 1}`, () => this.show({ kind: 'result', index })),
      grid,
      json: null,
      jsonStale: true,
      mode: 'grid',
    };
    this.tabs.push(tab);
    this.tabs.sort((a, b) => a.index - b.index);
    this.tabsBar.replaceChildren(...this.tabs.map((t) => t.button), this.messagesTab);
    this.panels.append(grid.element);
    this.renderResults();
  }

  private clearTabs(): void {
    for (const tab of this.tabs) {
      tab.grid.dispose();
      tab.json?.dom.remove();
      tab.json?.destroy();
    }
    this.tabs = [];
    this.tabsBar.replaceChildren(this.messagesTab);
  }

  private show(which: Shown): void {
    this.current = which;
    this.renderResults();
  }

  private setMode(mode: 'grid' | 'json'): void {
    const tab = this.currentTab();
    if (!tab || tab.mode === mode) return;
    tab.mode = mode;
    this.renderResults();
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
    if (tab) {
      this.modeBtns.grid.classList.toggle('active', tab.mode === 'grid');
      this.modeBtns.json.classList.toggle('active', tab.mode === 'json');
    }
    this.renderFooter();
  }

  /** Drawn on first showing, then redrawn only once the result ends: redrawing per 200-row batch would be quadratic. */
  private drawJson(tab: ResultTab): void {
    const result = this.state.results[tab.index];
    if (!result) return;
    const text = JSON.stringify(toJsonView(result), null, 2);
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
    const busy = this.running || this.fetching;
    if (result) {
      this.footerTextEl.textContent = footerText(result, busy ? null : this.elapsedMs);
    } else if (busy) {
      this.footerTextEl.textContent = this.fetching ? 'Fetching…' : 'Running…';
    } else {
      this.footerTextEl.textContent = this.elapsedMs !== null ? elapsedText(this.elapsedMs) : '';
    }
    this.fetchMoreBtn.hidden = !result?.more;
    this.fetchMoreBtn.disabled = busy || !this.runId;
  }

  private message(text: string, error = false): void {
    const line = document.createElement('div');
    line.className = error ? 'db-message error' : 'db-message';
    line.textContent = text;
    this.messagesPanel.append(line);
    this.messagesPanel.scrollTop = this.messagesPanel.scrollHeight;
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
    const busy = this.running || this.fetching;
    this.picker.disabled = busy || this.connecting;
    this.editBtn.disabled = !conn;
    this.connectBtn.textContent = this.session ? 'Disconnect' : this.connecting ? 'Connecting…' : 'Connect';
    this.connectBtn.title = this.session ? 'Close this session' : 'Open a session on this connection';
    this.connectBtn.disabled = !conn || this.connecting || busy;
    this.runBtn.disabled = !conn || busy || this.connecting;
    this.cancelBtn.disabled = !busy;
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
