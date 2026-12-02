import './schemaTree.css';
import { attachContextMenu } from './contextMenu';
import { item, separator, type MenuEntry } from './contextMenuModel';
import { copyText } from './copyText';
import type { SchemaNode } from './databaseApi';
import {
  columnTitle,
  insertText,
  isTableLike,
  kindBadge,
  loadedTables,
  newTreeState,
  pathKey,
  pruneState,
  refOf,
  ROOT_KEY,
  stepKey,
  treeArrow,
  visibleRows,
  type NavKey,
  type TreeRow,
} from './schemaTreeModel';
import { countRowsSql, qualifiedName, selectTopSql, type Dialect } from './sqlDialect';

/** Rows "Select top" asks for. */
const TOP_ROWS = 1000;

export interface SchemaTreeOptions {
  /** One level of the tree: the children of the node at `path`, `[]` for the root. */
  load: (path: string[]) => Promise<SchemaNode[]>;
  dialect: Dialect;
  /** A quoted name for the editor, at its cursor. */
  onInsert: (text: string) => void;
  /** A generated query the pane puts in the editor and runs. */
  onRun: (sql: string) => void;
  onError: (message: string) => void;
  /** Loaded levels changed (a load, a refresh, a clear), so completion should be rebuilt. */
  onSchemaChange?: () => void;
}

/** The table the last Select top browsed, for naming an INSERT export. */
export interface BrowsedTable {
  schema: string | null;
  table: string;
  /** Quoted and qualified for the dialect, as `Select top` wrote it. */
  qualified: string;
}

function messageOf(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/**
 * The Database pane's schema tree (docs/design/database.md section 4.33): one level per expand,
 * a filter over the levels loaded so far, a menu on tables and views, and the loaded tables and
 * columns for the editor's completion. State and path rules are in `schemaTreeModel.ts`.
 */
export class SchemaTree {
  readonly element: HTMLElement;

  private readonly filterInput: HTMLInputElement;
  private readonly rowsEl: HTMLElement;
  private readonly detachMenu: () => void;
  private readonly state = newTreeState();
  private readonly loading = new Set<string>();
  private readonly rowEls = new Map<string, HTMLElement>();

  private dialect: Dialect;
  private activeDatabase: string | null = null;
  private cursor: string | null = null;
  private filter = '';
  private browsed: BrowsedTable | null = null;
  private rootState: 'unloaded' | 'loading' | 'loaded' = 'unloaded';
  // Bumped by clear() and dispose(), so a load that finishes after either is dropped.
  private generation = 0;
  private disposed = false;

  constructor(private readonly opts: SchemaTreeOptions) {
    this.dialect = opts.dialect;

    this.element = document.createElement('div');
    this.element.className = 'schema-tree';

    this.filterInput = document.createElement('input');
    this.filterInput.type = 'search';
    this.filterInput.className = 'schema-filter';
    this.filterInput.placeholder = 'Filter';
    this.filterInput.spellcheck = false;
    this.filterInput.setAttribute('aria-label', 'Filter the schema tree');
    this.filterInput.addEventListener('input', () => {
      this.filter = this.filterInput.value;
      this.render();
    });
    this.filterInput.addEventListener('keydown', (e) => this.onFilterKey(e));

    this.rowsEl = document.createElement('div');
    this.rowsEl.className = 'schema-rows';
    this.rowsEl.tabIndex = 0;
    this.rowsEl.setAttribute('role', 'tree');
    this.rowsEl.setAttribute('aria-label', 'Schema');
    this.rowsEl.addEventListener('keydown', (e) => this.onKey(e));
    this.rowsEl.addEventListener('click', (e) => this.onClick(e));
    this.rowsEl.addEventListener('dblclick', (e) => this.onDoubleClick(e));
    // The tree holds focus, not a row, so the Menu key and Shift+F10 act on the cursor's row.
    this.detachMenu = attachContextMenu(this.rowsEl, (e, keyboard) => {
      const key = keyboard ? this.cursor : this.rowKeyOf(e.target);
      const row = key === null ? null : this.rowFor(key);
      if (!row) return { entries: this.backgroundMenu() };
      this.cursor = row.key;
      this.render();
      return { entries: this.menuFor(row.node), target: this.rowEls.get(row.key) ?? null };
    });

    this.element.append(this.filterInput, this.rowsEl);
    this.render();
  }

  /** Changes how names are quoted and generated; the pane clears the tree when the engine changes. */
  setDialect(dialect: Dialect): void {
    this.dialect = dialect;
    this.notifySchema();
  }

  /**
   * The database the pane is connected to, on the server engines (null for SQLite or none yet).
   * Marked in the tree, and the only one whose tables completion offers.
   */
  setActiveDatabase(name: string | null): void {
    if (this.activeDatabase === name) return;
    this.activeDatabase = name;
    this.render();
    this.notifySchema();
  }

  focus(): void {
    this.rowsEl.focus();
  }

  /** The loaded tables and their loaded columns, in the shape `queryEditor.setSchema` takes. */
  loadedSchema(): { tables: Record<string, string[]> } {
    return { tables: loadedTables(this.state, this.dialect, this.activeDatabase) };
  }

  /** The table the last Select top browsed, null until one runs and after `clear()`. */
  lastBrowsed(): BrowsedTable | null {
    return this.browsed;
  }

  /**
   * Reloads from the server, keeping every expanded node open. With no `path` it reloads the root
   * (the first load too) and every expanded level; with one, that node's children, when loaded.
   * A level that fails to reload keeps what it had and reports through `onError`.
   */
  async refresh(path?: string[]): Promise<void> {
    const target = path ?? [];
    const key = pathKey(target);
    if (key !== ROOT_KEY && !this.state.children.has(key)) return;
    const gen = this.generation;
    if (key === ROOT_KEY && this.rootState === 'unloaded') {
      this.rootState = 'loading';
      this.render();
    }
    await this.reload(target);
    if (gen !== this.generation) return;
    if (key === ROOT_KEY) this.rootState = this.state.children.has(ROOT_KEY) ? 'loaded' : 'unloaded';
    pruneState(this.state);
    this.render();
    this.notifySchema();
  }

  /** Opens the node at `path` and loads its children; its parents must already be loaded. */
  async expand(path: string[]): Promise<void> {
    const key = pathKey(path);
    const gen = this.generation;
    this.state.open.add(key);
    if (!this.state.children.has(key)) {
      this.loading.add(key);
      this.render();
      const nodes = await this.fetch(path);
      if (gen !== this.generation) return;
      this.loading.delete(key);
      if (nodes) this.state.children.set(key, nodes);
      else this.state.open.delete(key);
      this.notifySchema();
    }
    this.render();
  }

  /** Forgets everything loaded, for a disconnect or another connection. The filter text stays. */
  clear(): void {
    this.generation++;
    this.state.children.clear();
    this.state.open.clear();
    this.loading.clear();
    this.cursor = null;
    this.browsed = null;
    this.activeDatabase = null;
    this.rootState = 'unloaded';
    this.render();
    this.notifySchema();
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.generation++;
    this.detachMenu();
    this.element.remove();
  }

  // ---- Loading ------------------------------------------------------------------------------

  /** Loads one level; null (after reporting) on failure, or when the tree was cleared meanwhile. */
  private async fetch(path: string[]): Promise<SchemaNode[] | null> {
    const gen = this.generation;
    try {
      const nodes = await this.opts.load(path);
      return gen === this.generation ? nodes : null;
    } catch (e) {
      if (gen === this.generation) this.opts.onError(messageOf(e));
      return null;
    }
  }

  /** Replaces a level and, in parallel, every expanded node under it. */
  private async reload(path: string[]): Promise<void> {
    const nodes = await this.fetch(path);
    if (!nodes) return;
    this.state.children.set(pathKey(path), nodes);
    const open = nodes.filter((n) => n.expandable && this.state.open.has(pathKey(n.path)));
    await Promise.all(open.map((n) => this.reload(n.path)));
  }

  private notifySchema(): void {
    if (!this.disposed) this.opts.onSchemaChange?.();
  }

  // ---- Rendering ----------------------------------------------------------------------------

  private rows(): TreeRow[] {
    return visibleRows(this.state, this.filter, this.loading);
  }

  private rowFor(key: string): TreeRow | undefined {
    return this.rows().find((r) => r.key === key);
  }

  private render(): void {
    if (this.disposed) return;
    const rows = this.rows();
    if (this.cursor !== null && !rows.some((r) => r.key === this.cursor)) this.cursor = null;

    this.rowEls.clear();
    const frag = document.createDocumentFragment();
    for (const row of rows) {
      const el = this.rowElement(row);
      this.rowEls.set(row.key, el);
      frag.append(el);
      if (row.status !== null) frag.append(this.noteElement(row.status === 'loading' ? 'Loading...' : 'Empty', row.depth + 1));
    }
    if (rows.length === 0) frag.append(this.noteElement(this.emptyText(), 0));
    this.rowsEl.replaceChildren(frag);
  }

  private emptyText(): string {
    if (this.filter.trim() !== '') return 'No loaded names match.';
    if (this.rootState === 'loading') return 'Loading...';
    return this.rootState === 'loaded' ? 'Nothing to show.' : 'Not loaded.';
  }

  private noteElement(text: string, depth: number): HTMLElement {
    const note = document.createElement('div');
    note.className = 'schema-note';
    note.style.setProperty('--depth', String(depth));
    note.textContent = text;
    return note;
  }

  private rowElement(row: TreeRow): HTMLElement {
    const { node } = row;
    const el = document.createElement('div');
    el.className = `schema-row kind-${node.kind}`;
    el.dataset.key = row.key;
    el.style.setProperty('--depth', String(row.depth));
    el.setAttribute('role', 'treeitem');
    el.setAttribute('aria-level', String(row.depth + 1));
    el.setAttribute('aria-selected', String(row.key === this.cursor));
    if (node.expandable) el.setAttribute('aria-expanded', String(row.open));
    if (row.key === this.cursor) el.classList.add('cursor');
    if (node.kind === 'database' && this.dialect !== 'sqlite' && node.name === this.activeDatabase) {
      el.classList.add('active');
    }

    const twisty = document.createElement('span');
    twisty.className = 'schema-twisty';
    twisty.textContent = node.expandable ? (row.open ? '▾' : '▸') : '';

    const badge = document.createElement('span');
    badge.className = 'schema-badge';
    const { text, label } = kindBadge(node.kind);
    badge.textContent = text;
    badge.title = label;

    const name = document.createElement('span');
    name.className = 'schema-name';
    name.textContent = node.name;

    el.append(twisty, badge, name);

    if (node.kind === 'column') {
      el.title = columnTitle(node);
      if (node.detail) el.append(this.span('schema-detail', node.detail));
      if (node.primaryKey) el.append(this.span('schema-pk', 'PK', 'Primary key'));
    } else if (node.detail) {
      // An index's columns.
      el.append(this.span('schema-detail', node.detail));
    }
    return el;
  }

  private span(className: string, text: string, title?: string): HTMLElement {
    const el = document.createElement('span');
    el.className = className;
    el.textContent = text;
    if (title) el.title = title;
    return el;
  }

  private scrollToCursor(): void {
    if (this.cursor !== null) this.rowEls.get(this.cursor)?.scrollIntoView({ block: 'nearest' });
  }

  // ---- Input --------------------------------------------------------------------------------

  private rowKeyOf(target: EventTarget | null): string | null {
    if (!(target instanceof Element)) return null;
    return target.closest<HTMLElement>('.schema-row')?.dataset.key ?? null;
  }

  private onClick(e: MouseEvent): void {
    const key = this.rowKeyOf(e.target);
    const row = key === null ? undefined : this.rowFor(key);
    if (!row) return;
    this.cursor = row.key;
    if (row.node.expandable && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
      this.toggle(row);
      return;
    }
    this.render();
  }

  /**
   * Inserts a name only: its two clicks already toggled an expandable row open and shut, so
   * toggling here as Enter does would leave it flipped.
   */
  private onDoubleClick(e: MouseEvent): void {
    if (e.target instanceof Element && e.target.closest('.schema-twisty')) return;
    const key = this.rowKeyOf(e.target);
    const row = key === null ? undefined : this.rowFor(key);
    if (!row) return;
    const text = insertText(row.node, this.dialect);
    if (text !== null) this.opts.onInsert(text);
  }

  /** Enter: a name goes into the editor, and anything with children opens or closes. */
  private activate(row: TreeRow): void {
    const text = insertText(row.node, this.dialect);
    if (text !== null) this.opts.onInsert(text);
    else if (row.node.expandable) this.toggle(row);
  }

  private toggle(row: TreeRow): void {
    if (!row.node.expandable) return;
    if (row.open) {
      this.state.open.delete(row.key);
      this.render();
    } else {
      void this.expand(row.node.path);
    }
  }

  private onKey(e: KeyboardEvent): void {
    if (e.ctrlKey || e.altKey || e.metaKey) return;
    const rows = this.rows();
    const current = this.cursor === null ? undefined : rows.find((r) => r.key === this.cursor);
    switch (e.key) {
      case 'ArrowDown':
      case 'ArrowUp':
      case 'Home':
      case 'End': {
        e.preventDefault();
        this.cursor = stepKey(rows, this.cursor, e.key as NavKey);
        this.render();
        this.scrollToCursor();
        return;
      }
      case 'ArrowRight':
      case 'ArrowLeft': {
        e.preventDefault();
        const move = treeArrow(rows, this.cursor, e.key);
        if (!move) return;
        if (move.type === 'move') {
          this.cursor = move.key;
          this.render();
          this.scrollToCursor();
        } else if (current) {
          this.toggle(current);
        }
        return;
      }
      case 'Enter':
        e.preventDefault();
        if (current) this.activate(current);
        return;
      case 'Escape':
        if (this.filter !== '') {
          e.preventDefault();
          this.setFilter('');
        }
        return;
    }
  }

  private onFilterKey(e: KeyboardEvent): void {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      this.setFilter('');
      this.focus();
    } else if (e.key === 'ArrowDown' || e.key === 'Enter') {
      e.preventDefault();
      e.stopPropagation();
      this.focus();
      if (this.cursor === null) this.cursor = stepKey(this.rows(), null, 'Home');
      this.render();
    }
  }

  private setFilter(value: string): void {
    this.filter = value;
    this.filterInput.value = value;
    this.render();
  }

  // ---- Menus --------------------------------------------------------------------------------

  private backgroundMenu(): MenuEntry[] {
    return [item('Refresh', () => void this.refresh())];
  }

  private menuFor(node: SchemaNode): MenuEntry[] {
    const entries: MenuEntry[] = [];
    const ref = refOf(node, this.dialect);
    const text = insertText(node, this.dialect);

    if (ref && isTableLike(node.kind)) {
      entries.push(
        item(`Select top ${TOP_ROWS}`, () => {
          this.browsed = {
            schema: ref.schema,
            table: ref.name,
            qualified: qualifiedName(this.dialect, ref.schema ? [ref.schema, ref.name] : [ref.name]),
          };
          this.opts.onRun(selectTopSql(this.dialect, ref.schema, ref.name, TOP_ROWS));
        }),
        item('Count rows', () => this.opts.onRun(countRowsSql(this.dialect, ref.schema, ref.name))),
        separator(),
      );
    }
    if (text !== null) {
      entries.push(
        item('Copy name', () => void copyText(text, 'name')),
        item('Insert name at cursor', () => this.opts.onInsert(text)),
      );
    } else if (node.kind === 'index') {
      entries.push(item('Copy name', () => void copyText(node.name, 'name')));
    }
    if (entries.length > 0) entries.push(separator());
    // A node not loaded yet has nothing to reload, so Refresh reads its parent level again,
    // which is where a table created since the last load would appear.
    const loaded = this.state.children.has(pathKey(node.path));
    const target = loaded ? node.path : node.path.slice(0, -1);
    entries.push(item('Refresh', () => void this.refresh(target)));
    return entries;
  }
}
