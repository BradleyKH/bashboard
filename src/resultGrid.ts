import './resultGrid.css';
import { CellViewer, type FullCellValue } from './cellViewer';
import { copyText } from './copyText';
import { cellText, toTsv, type Cell, type CellRange, type ColumnInfo } from './databaseModel';
import { primaryOnly } from './platform';
import {
  CELL_PADDING,
  MIN_COLUMN_WIDTH,
  alignsRight,
  clampCell,
  columnAt,
  columnOffsets,
  filterOrder,
  initialColumnWidth,
  nextSort,
  normalizeRange,
  rangeContains,
  sortOrder,
  visibleColumns,
  visibleRows,
  type SortDirection,
} from './resultGridModel';

export interface ResultGridOptions {
  /**
   * Fetches a cut cell's full value. `sourceRow` is the row's arrival index, which is what the
   * core's `db_cell` indexes, not its position after a local sort.
   */
  loadCell?: (sourceRow: number, col: number) => Promise<FullCellValue>;
  /** The starting zoom level; 1 when absent. */
  zoom?: number;
  /** Shift+Enter on the focused cell: its arrival index and its position among the displayed rows. */
  onRowView?: (sourceRow: number, displayRow: number) => void;
  /** The platform's find chord (Ctrl+F, Cmd+F on macOS) while the grid has focus. */
  onFind?: () => void;
}

const ROW_HEIGHT = 22;
const HEADER_HEIGHT = 36;
const ROW_OVERSCAN = 8;
const COL_OVERSCAN = 2;
// Layout cost grows with text length even when clipped, and a cut value can be 64 KiB.
const MAX_DRAWN_CHARS = 400;
const SAMPLE_ROWS = 50;

interface Pos {
  row: number;
  col: number;
}

/**
 * One result set as a virtualized grid (docs/design/database.md section 4.33). Only the rows
 * and columns in view are in the DOM, so 100,000 rows scroll smoothly. Rows are shown in
 * arrival order unless a header click sorts them locally, then narrowed by the filter; selection
 * and keys use displayed positions, mapped through `order` to the arrival index the rows are
 * stored under. Column
 * widths are kept at zoom 1 and scaled into `offsets`, so a zoom keeps a dragged width's share.
 */
export class ResultGrid {
  readonly element: HTMLElement;
  private readonly sortNote: HTMLElement;
  private readonly viewport: HTMLElement;
  private readonly content: HTMLElement;
  private readonly header: HTMLElement;
  private readonly body: HTMLElement;
  private readonly viewer = new CellViewer();
  private readonly resizeObserver: ResizeObserver;
  private readonly cleanups: (() => void)[] = [];

  private columns: ColumnInfo[] = [];
  private rows: Cell[][] = [];
  private widths: number[] = [];
  /** Column edges in drawn px, from `widths` scaled by `zoom`. */
  private offsets: number[] = [0];
  private zoom = 1;
  private rowHeight = ROW_HEIGHT;
  private headerHeight = HEADER_HEIGHT;
  /** Arrival indices in display order, after sort and filter; null when neither applies. */
  private order: number[] | null = null;
  private filter = '';
  private sort: { col: number; direction: SortDirection } | null = null;
  private anchor: Pos | null = null;
  private focusPos: Pos | null = null;
  private frame = 0;
  /** Rows arrived since `order` was built, so a sort or filter has to be applied again. */
  private resortPending = false;
  private disposed = false;
  private endDrag: (() => void) | null = null;
  private justResized = false;

  constructor(private readonly opts: ResultGridOptions = {}) {
    this.element = document.createElement('div');
    this.element.className = 'result-grid';
    this.element.tabIndex = 0;
    this.element.setAttribute('role', 'grid');

    this.sortNote = document.createElement('div');
    this.sortNote.className = 'result-grid-sort-note';
    this.sortNote.hidden = true;

    this.viewport = document.createElement('div');
    this.viewport.className = 'result-grid-viewport';
    this.content = document.createElement('div');
    this.content.className = 'result-grid-content';
    this.header = document.createElement('div');
    this.header.className = 'result-grid-header';
    this.body = document.createElement('div');
    this.body.className = 'result-grid-body';
    this.content.append(this.header, this.body);
    this.viewport.append(this.content);
    this.element.append(this.sortNote, this.viewport);

    this.listen(this.viewport, 'scroll', () => this.schedule());
    this.listen(this.body, 'mousedown', (e) => this.onBodyMouseDown(e as MouseEvent));
    this.listen(this.body, 'dblclick', (e) => this.onBodyDoubleClick(e as MouseEvent));
    this.listen(this.element, 'keydown', (e) => this.onKeyDown(e as KeyboardEvent));
    this.resizeObserver = new ResizeObserver(() => this.schedule());
    this.resizeObserver.observe(this.viewport);
    this.applyZoom(opts.zoom ?? 1);
  }

  /** Scales the text, row height, and column widths. */
  setZoom(zoom: number): void {
    if (zoom === this.zoom) return;
    this.applyZoom(zoom);
    this.renderHeader();
    this.schedule();
  }

  private applyZoom(zoom: number): void {
    this.zoom = zoom;
    this.rowHeight = Math.round(ROW_HEIGHT * zoom);
    this.headerHeight = Math.round(HEADER_HEIGHT * zoom);
    this.element.style.setProperty('--grid-zoom', String(zoom));
    this.element.style.setProperty('--grid-row-height', `${this.rowHeight}px`);
    this.header.style.height = `${this.headerHeight}px`;
    this.relayout();
  }

  private relayout(): void {
    this.offsets = columnOffsets(this.widths.map((w) => Math.round(w * this.zoom)));
  }

  private columnWidth(c: number): number {
    return this.offsets[c + 1] - this.offsets[c];
  }

  /** Shows a new result, clearing sort and selection. The rows are copied, not kept. */
  setResult(result: { columns: ColumnInfo[]; rows: Cell[][] }): void {
    this.columns = result.columns;
    this.rows = result.rows.slice();
    const sample = this.rows.slice(0, SAMPLE_ROWS);
    this.widths = this.columns.map((c, i) => initialColumnWidth(c, sample.map((r) => r[i] ?? null)));
    this.relayout();
    this.sort = null;
    // The filter outlives a re-run, so the same text keeps narrowing the new rows.
    this.rebuildOrder();
    this.anchor = this.focusPos = null;
    this.viewport.scrollTop = 0;
    this.viewport.scrollLeft = 0;
    this.renderHeader();
    this.schedule();
  }

  /** Adds rows that arrived after `setResult`; a local sort or filter takes them in on the next frame. */
  appendRows(rows: Cell[][]): void {
    for (const row of rows) this.rows.push(row);
    if (this.sort || this.filter.trim() !== '') this.resortPending = true;
    this.schedule();
  }

  /** Keeps the rows with a cell containing `text`, ignoring case; blank shows every row. */
  setFilter(text: string): void {
    if (text === this.filter) return;
    this.filter = text;
    this.rebuildOrder();
    // The selection named displayed rows, which now hold other data.
    const first = clampCell(0, 0, this.displayCount(), this.columns.length);
    this.anchor = this.focusPos = first;
    this.viewport.scrollTop = 0;
    this.schedule();
  }

  /** The displayed row count against every fetched row. */
  matchCount(): { shown: number; total: number } {
    return { shown: this.displayCount(), total: this.rows.length };
  }

  /** The arrival index of each displayed row, in display order, for stepping between rows. */
  displayedSourceRows(): number[] {
    this.flushOrder();
    return this.order ? this.order.slice() : this.rows.map((_, i) => i);
  }

  /** Selects one cell of displayed row `row`, keeping the focused column, and scrolls to it. */
  selectRow(row: number): void {
    const pos = clampCell(row, this.focusPos?.col ?? 0, this.displayCount(), this.columns.length);
    if (!pos) return;
    this.anchor = this.focusPos = pos;
    this.scrollIntoView(pos);
    this.schedule();
  }

  focus(): void {
    this.element.focus({ preventScroll: true });
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    cancelAnimationFrame(this.frame);
    this.resizeObserver.disconnect();
    for (const fn of this.cleanups) fn();
    this.endDrag?.();
    this.viewer.close();
    this.element.remove();
  }

  // ---- Rendering ------------------------------------------------------------------------

  private schedule(): void {
    if (this.disposed || this.frame) return;
    this.frame = requestAnimationFrame(() => {
      this.frame = 0;
      this.flushOrder();
      this.renderBody();
    });
  }

  private sourceRow(displayRow: number): number {
    return this.order ? this.order[displayRow] : displayRow;
  }

  /** Rebuilds `order` from the sort, then the filter. */
  private rebuildOrder(): void {
    this.resortPending = false;
    const sorted = this.sort ? sortOrder(this.rows, this.sort.col, this.sort.direction) : null;
    if (this.filter.trim() === '') {
      this.order = sorted;
      return;
    }
    this.order = filterOrder(this.rows, sorted ?? this.rows.map((_, i) => i), this.filter);
  }

  private flushOrder(): void {
    if (this.resortPending) this.rebuildOrder();
  }

  /** The number of displayed rows. */
  private displayCount(): number {
    this.flushOrder();
    return this.order ? this.order.length : this.rows.length;
  }

  private renderHeader(): void {
    const total = this.offsets[this.offsets.length - 1];
    this.content.style.width = `${total}px`;
    this.header.style.width = `${total}px`;
    const cells = this.columns.map((column, c) => {
      const cell = document.createElement('div');
      cell.className = 'result-grid-head';
      cell.setAttribute('role', 'columnheader');
      cell.style.left = `${this.offsets[c]}px`;
      cell.style.width = `${this.columnWidth(c)}px`;
      const name = document.createElement('span');
      name.className = 'result-grid-head-name';
      name.textContent = column.name === '' ? '?column?' : column.name;
      const type = document.createElement('span');
      type.className = 'result-grid-head-type';
      type.textContent = column.typeName;
      if (this.sort?.col === c) {
        const arrow = document.createElement('span');
        arrow.className = 'result-grid-head-sort';
        arrow.textContent = this.sort.direction === 'asc' ? ' ▲' : ' ▼';
        name.append(arrow);
        cell.setAttribute('aria-sort', this.sort.direction === 'asc' ? 'ascending' : 'descending');
      }
      cell.title = `${column.name} ${column.typeName}\nClick to sort the fetched rows`;
      const handle = document.createElement('div');
      handle.className = 'result-grid-resize';
      handle.addEventListener('mousedown', (e) => this.startResize(e, c));
      handle.addEventListener('click', (e) => e.stopPropagation());
      handle.addEventListener('dblclick', (e) => {
        e.stopPropagation();
        this.fitColumn(c);
      });
      cell.addEventListener('click', () => this.toggleSort(c));
      cell.append(name, type, handle);
      return cell;
    });
    this.header.replaceChildren(...cells);

    if (this.sort) {
      const column = this.columns[this.sort.col];
      this.sortNote.textContent = `Sorted locally by ${column?.name ?? ''}, ${this.sort.direction === 'asc' ? 'ascending' : 'descending'}; only the fetched rows`;
      this.sortNote.hidden = false;
    } else {
      this.sortNote.hidden = true;
    }
  }

  private renderBody(): void {
    const rowCount = this.displayCount();
    this.content.style.height = `${this.headerHeight + rowCount * this.rowHeight}px`;
    const bodyHeight = Math.max(0, this.viewport.clientHeight - this.headerHeight);
    const rowsInView = visibleRows(this.viewport.scrollTop, bodyHeight, this.rowHeight, rowCount, ROW_OVERSCAN);
    const colsInView = visibleColumns(this.offsets, this.viewport.scrollLeft, this.viewport.clientWidth, COL_OVERSCAN);
    const range = this.anchor && this.focusPos ? this.selection() : null;

    const lines: HTMLElement[] = [];
    for (let r = rowsInView.start; r < rowsInView.end; r++) {
      const row = this.rows[this.sourceRow(r)];
      const line = document.createElement('div');
      line.className = 'result-grid-row';
      line.setAttribute('role', 'row');
      line.style.top = `${this.headerHeight + r * this.rowHeight}px`;
      line.style.height = `${this.rowHeight}px`;
      for (let c = colsInView.start; c < colsInView.end; c++) {
        line.append(this.cellElement(row[c] ?? null, r, c, range));
      }
      lines.push(line);
    }
    this.body.replaceChildren(...lines);
  }

  private cellElement(cell: Cell, r: number, c: number, range: CellRange | null): HTMLElement {
    const el = document.createElement('div');
    el.className = 'result-grid-cell';
    el.setAttribute('role', 'gridcell');
    el.style.left = `${this.offsets[c]}px`;
    el.style.width = `${this.columnWidth(c)}px`;
    if (cell === null) {
      el.classList.add('is-null');
      el.textContent = 'NULL';
    } else {
      const text = cellText(cell);
      el.textContent = text.length > MAX_DRAWN_CHARS ? text.slice(0, MAX_DRAWN_CHARS) : text;
      if (text === '') el.classList.add('is-empty');
      if (typeof cell === 'object') el.classList.add('is-cut');
      if (typeof cell === 'boolean') el.classList.add('is-bool');
    }
    if (alignsRight(cell, this.columns[c])) el.classList.add('is-number');
    if (range && rangeContains(range, r, c)) el.classList.add('is-selected');
    if (this.focusPos && this.focusPos.row === r && this.focusPos.col === c) el.classList.add('is-focus');
    return el;
  }

  // ---- Sort and resize -------------------------------------------------------------------

  private toggleSort(col: number): void {
    if (this.justResized) return;
    this.sort = nextSort(this.sort, col);
    this.rebuildOrder();
    // The selection named displayed rows, which now hold other data.
    this.anchor = this.focusPos = null;
    this.renderHeader();
    this.schedule();
  }

  private startResize(e: MouseEvent, col: number): void {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const startX = e.clientX;
    const startWidth = this.widths[col];
    const move = (ev: MouseEvent): void => {
      this.widths[col] = Math.max(MIN_COLUMN_WIDTH, Math.round(startWidth + (ev.clientX - startX) / this.zoom));
      this.relayout();
      this.renderHeader();
      this.schedule();
    };
    this.element.classList.add('is-resizing');
    this.trackDrag(move, () => {
      this.element.classList.remove('is-resizing');
      // The click that follows mouseup can land on a header cell, which must not sort.
      this.justResized = true;
      setTimeout(() => (this.justResized = false), 0);
    });
  }

  /** Widens or narrows a column to its widest value or header, as a divider double-click does. */
  private fitColumn(col: number): void {
    const column = this.columns[col];
    if (!column) return;
    // Widths are kept at zoom 1, so measure in the zoom-1 font sizes from resultGrid.css.
    const family = getComputedStyle(this.element).fontFamily;
    const ctx = document.createElement('canvas').getContext('2d');
    if (!ctx) return;
    const measure = (text: string, font: string): number => {
      ctx.font = `${font} ${family}`;
      return ctx.measureText(text).width;
    };
    const arrow = this.sort?.col === col ? (this.sort.direction === 'asc' ? ' ▲' : ' ▼') : '';
    const name = column.name === '' ? '?column?' : column.name;
    let widest = Math.max(measure(name + arrow, '600 12px'), measure(column.typeName, '10px'));
    let widestLen = 0;
    let sawNull = false;
    let sawEmpty = false;
    for (const row of this.rows) {
      const cell = row[col] ?? null;
      if (cell === null) {
        sawNull = true;
        continue;
      }
      let text = cellText(cell);
      if (text === '') {
        sawEmpty = true;
        continue;
      }
      if (text.length > MAX_DRAWN_CHARS) text = text.slice(0, MAX_DRAWN_CHARS);
      // A monospace glyph is at most double width, so a value under half the longest yet seen
      // cannot be wider; skipping it keeps a 100,000-row column to a handful of measurements.
      if (text.length * 2 < widestLen) continue;
      widestLen = Math.max(widestLen, text.length);
      // A cut value's corner mark takes 6 px more right padding (.is-cut).
      widest = Math.max(widest, measure(text, '12px') + (typeof cell === 'object' ? 6 : 0));
    }
    if (sawNull) widest = Math.max(widest, measure('NULL', 'italic 11px'));
    if (sawEmpty) widest = Math.max(widest, measure("''", '12px'));
    // The padding plus the 1 px right border, rounded up so the text does not ellipsize.
    this.widths[col] = Math.max(MIN_COLUMN_WIDTH, Math.ceil(widest) + CELL_PADDING + 1);
    this.relayout();
    this.renderHeader();
    this.schedule();
  }

  // ---- Selection -------------------------------------------------------------------------

  private selection(): CellRange {
    const a = this.anchor!;
    const f = this.focusPos!;
    return normalizeRange({ row0: a.row, col0: a.col, row1: f.row, col1: f.col });
  }

  /** The cell under a mouse event, in displayed positions, clamped to the grid. */
  private cellFromEvent(e: MouseEvent): Pos | null {
    const rect = this.viewport.getBoundingClientRect();
    const x = e.clientX - rect.left + this.viewport.scrollLeft;
    const y = e.clientY - rect.top + this.viewport.scrollTop - this.headerHeight;
    return clampCell(Math.floor(y / this.rowHeight), columnAt(this.offsets, x), this.displayCount(), this.columns.length);
  }

  private onBodyMouseDown(e: MouseEvent): void {
    if (e.button !== 0) return;
    const pos = this.cellFromEvent(e);
    if (!pos) return;
    e.preventDefault();
    this.focus();
    if (e.shiftKey && this.anchor) this.focusPos = pos;
    else this.anchor = this.focusPos = pos;
    this.schedule();

    const move = (ev: MouseEvent): void => {
      const p = this.cellFromEvent(ev);
      if (!p || (p.row === this.focusPos?.row && p.col === this.focusPos?.col)) return;
      this.focusPos = p;
      this.scrollIntoView(p);
      this.schedule();
    };
    this.trackDrag(move, () => {});
  }

  /** Follows the mouse on the window until the button is released or the grid is disposed. */
  private trackDrag(move: (e: MouseEvent) => void, done: () => void): void {
    this.endDrag?.();
    const end = (): void => {
      window.removeEventListener('mousemove', move);
      window.removeEventListener('mouseup', end);
      this.endDrag = null;
      done();
    };
    window.addEventListener('mousemove', move);
    window.addEventListener('mouseup', end);
    this.endDrag = end;
  }

  private onBodyDoubleClick(e: MouseEvent): void {
    const pos = this.cellFromEvent(e);
    if (pos) this.openViewer(pos);
  }

  private moveFocus(dRow: number, dCol: number, extend: boolean): void {
    const from = this.focusPos ?? { row: 0, col: 0 };
    const pos = clampCell(from.row + dRow, from.col + dCol, this.displayCount(), this.columns.length);
    if (!pos) return;
    if (!extend || !this.anchor) this.anchor = pos;
    this.focusPos = pos;
    this.scrollIntoView(pos);
    this.schedule();
  }

  private scrollIntoView(pos: Pos): void {
    const v = this.viewport;
    const top = pos.row * this.rowHeight;
    const bodyHeight = v.clientHeight - this.headerHeight;
    if (top < v.scrollTop) v.scrollTop = top;
    else if (top + this.rowHeight > v.scrollTop + bodyHeight) v.scrollTop = top + this.rowHeight - bodyHeight;
    const left = this.offsets[pos.col];
    const right = this.offsets[pos.col + 1];
    if (left < v.scrollLeft) v.scrollLeft = left;
    else if (right > v.scrollLeft + v.clientWidth) v.scrollLeft = Math.min(left, right - v.clientWidth);
  }

  // ---- Keys, copy, viewer ----------------------------------------------------------------

  private onKeyDown(e: KeyboardEvent): void {
    if (e.target !== this.element) return;
    const primary = primaryOnly(e);
    const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    const page = Math.max(1, Math.floor((this.viewport.clientHeight - this.headerHeight) / this.rowHeight) - 1);
    let handled = true;
    if (primary && !e.altKey && key === 'c') {
      this.copySelection(e.shiftKey);
    } else if (primary && !e.altKey && !e.shiftKey && key === 'a') {
      const count = this.displayCount();
      const all = clampCell(count - 1, this.columns.length - 1, count, this.columns.length);
      if (all) {
        this.anchor = { row: 0, col: 0 };
        this.focusPos = all;
        this.schedule();
      }
    } else if (primary && !e.altKey && !e.shiftKey && key === 'f' && this.opts.onFind) {
      this.opts.onFind();
    } else if (e.ctrlKey || e.metaKey || e.altKey) {
      handled = false;
    } else if (key === 'ArrowUp') this.moveFocus(-1, 0, e.shiftKey);
    else if (key === 'ArrowDown') this.moveFocus(1, 0, e.shiftKey);
    else if (key === 'ArrowLeft') this.moveFocus(0, -1, e.shiftKey);
    else if (key === 'ArrowRight') this.moveFocus(0, 1, e.shiftKey);
    else if (key === 'PageUp') this.moveFocus(-page, 0, e.shiftKey);
    else if (key === 'PageDown') this.moveFocus(page, 0, e.shiftKey);
    else if (key === 'Home') this.moveFocus(0, -this.columns.length, e.shiftKey);
    else if (key === 'End') this.moveFocus(0, this.columns.length, e.shiftKey);
    else if (key === 'Enter' && !e.shiftKey && this.focusPos) this.openViewer(this.focusPos);
    else if (key === 'Enter' && this.focusPos && this.opts.onRowView) {
      this.opts.onRowView(this.sourceRow(this.focusPos.row), this.focusPos.row);
    }
    else handled = false;
    if (handled) {
      // Keep the workspace keymap from also acting on a key the grid used.
      e.preventDefault();
      e.stopPropagation();
    }
  }

  private copySelection(withHeaders: boolean): void {
    if (!this.anchor || !this.focusPos) return;
    const range = this.selection();
    // toTsv reads rows by index, so hand it the displayed rows of the range in displayed order.
    const rows: Cell[][] = [];
    for (let r = range.row0; r <= range.row1; r++) rows.push(this.rows[this.sourceRow(r)]);
    const text = toTsv(
      { columns: this.columns, rows },
      { row0: 0, col0: range.col0, row1: rows.length - 1, col1: range.col1 },
      withHeaders,
    );
    const count = (range.row1 - range.row0 + 1) * (range.col1 - range.col0 + 1);
    void copyText(text, count === 1 ? 'cell' : 'cells');
  }

  private openViewer(pos: Pos): void {
    const column = this.columns[pos.col];
    const source = this.sourceRow(pos.row);
    const row = this.rows[source];
    if (!column || !row) return;
    const cell = row[pos.col] ?? null;
    const load = this.opts.loadCell;
    this.viewer.open({
      column: column.name,
      typeName: column.typeName,
      json: column.json,
      displayRow: pos.row,
      cell,
      load: cell !== null && typeof cell === 'object' && load ? () => load(source, pos.col) : undefined,
    });
  }

  private listen(target: EventTarget, type: string, fn: (e: Event) => void): void {
    target.addEventListener(type, fn);
    this.cleanups.push(() => target.removeEventListener(type, fn));
  }
}
