import './queryHistory.css';
import type { HistoryEntry } from './databaseApi';
import { filterHistory, outcomeLabel, summaryLine, whenLabel } from './queryHistoryModel';

export interface QueryHistoryListOptions {
  /** The History button; the popover opens under it, and a press on it is left to its own click. */
  anchor: HTMLElement;
  connectionName: string;
  /** Called on every open, so the list is current. */
  load: () => Promise<HistoryEntry[]>;
  onPick: (sql: string) => void;
  onClear: () => Promise<void>;
}

function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/**
 * A filterable popover of a connection's past queries under a toolbar button (docs/design/database.md
 * section 4.33). Picking a row hands its SQL to `onPick` and closes.
 */
export class QueryHistoryList {
  private popover: HTMLElement | null = null;
  private filter!: HTMLInputElement;
  private list!: HTMLElement;
  private footer!: HTMLElement;
  private previousFocus: HTMLElement | null = null;
  private entries: HistoryEntry[] = [];
  private shown: HistoryEntry[] = [];
  private highlight = 0;
  private confirming = false;
  private loaded = false;
  private loadError: string | null = null;
  // Bumped per open and close, so a load or clear that finishes after either is dropped.
  private generation = 0;

  constructor(private readonly opts: QueryHistoryListOptions) {}

  get isOpen(): boolean {
    return this.popover !== null;
  }

  toggle(): void {
    if (this.isOpen) this.close();
    else this.open();
  }

  open(): void {
    if (this.popover) return;
    const generation = ++this.generation;
    this.entries = [];
    this.shown = [];
    this.highlight = 0;
    this.confirming = false;
    this.loaded = false;
    this.loadError = null;
    this.previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;

    const popover = document.createElement('div');
    popover.className = 'qh-popover';
    popover.setAttribute('role', 'dialog');
    popover.setAttribute('aria-label', 'Query history');
    popover.tabIndex = -1;

    this.filter = document.createElement('input');
    this.filter.type = 'text';
    this.filter.className = 'qh-filter';
    this.filter.placeholder = 'Filter queries';
    this.filter.spellcheck = false;
    this.filter.setAttribute('aria-label', 'Filter queries');
    this.filter.addEventListener('input', () => {
      this.highlight = 0;
      this.renderList();
      this.place();
    });

    this.list = document.createElement('div');
    this.list.className = 'qh-list';
    this.list.setAttribute('role', 'listbox');

    this.footer = document.createElement('div');
    this.footer.className = 'qh-footer';

    popover.append(this.filter, this.list, this.footer);
    // xterm.js acts on the keypress that follows a keydown, and on keyup, so all three stop here;
    // that also keeps the pane's and the workspace's key handling out of the popover.
    popover.addEventListener('keydown', (e) => this.onKeyDown(e));
    popover.addEventListener('keypress', (e) => e.stopPropagation());
    popover.addEventListener('keyup', (e) => e.stopPropagation());
    // Keeps focus where it is while the pointer is down on a row; the field and buttons keep theirs.
    popover.addEventListener('mousedown', (e) => {
      const target = e.target as HTMLElement;
      if (target !== this.filter && !target.closest('button')) e.preventDefault();
    });

    this.popover = popover;
    document.addEventListener('mousedown', this.onOutside, true);
    window.addEventListener('blur', this.onBlur);
    document.body.append(popover);
    this.opts.anchor.classList.add('open');
    this.renderList();
    this.renderFooter();
    this.place();
    this.filter.focus();

    this.opts.load().then(
      (entries) => {
        if (generation !== this.generation) return;
        this.entries = entries;
        this.loaded = true;
        this.renderList();
        this.renderFooter();
        this.place();
      },
      (e) => {
        if (generation !== this.generation) return;
        this.loaded = true;
        this.loadError = errorText(e);
        this.renderList();
        this.place();
      },
    );
  }

  close(): void {
    const popover = this.popover;
    if (!popover) return;
    this.popover = null;
    this.generation++;
    document.removeEventListener('mousedown', this.onOutside, true);
    window.removeEventListener('blur', this.onBlur);
    popover.remove();
    this.opts.anchor.classList.remove('open');
    if (this.previousFocus?.isConnected) this.previousFocus.focus();
    this.previousFocus = null;
  }

  private readonly onOutside = (e: MouseEvent): void => {
    const node = e.target as Node;
    // A press on the anchor is left to its click, so the button toggles the popover.
    if (this.popover?.contains(node) || this.opts.anchor.contains(node)) return;
    this.close();
  };

  private readonly onBlur = (): void => this.close();

  private onKeyDown(e: KeyboardEvent): void {
    e.stopPropagation();
    const onButton = (e.target as HTMLElement).closest('button') !== null;
    switch (e.key) {
      case 'Escape':
        e.preventDefault();
        if (this.confirming) this.setConfirming(false);
        else this.close();
        break;
      case 'ArrowDown':
        e.preventDefault();
        this.moveHighlight(1);
        break;
      case 'ArrowUp':
        e.preventDefault();
        this.moveHighlight(-1);
        break;
      case 'Enter':
        // On a footer button, Enter is that button's click.
        if (onButton) break;
        e.preventDefault();
        if (this.shown[this.highlight]) this.pick(this.shown[this.highlight]);
        break;
    }
  }

  private moveHighlight(delta: number): void {
    if (this.shown.length === 0) return;
    this.highlight = (this.highlight + delta + this.shown.length) % this.shown.length;
    this.applyHighlight();
  }

  private applyHighlight(): void {
    const rows = this.list.querySelectorAll<HTMLElement>('.qh-row');
    rows.forEach((row, i) => {
      const on = i === this.highlight;
      row.classList.toggle('highlight', on);
      row.setAttribute('aria-selected', String(on));
      if (on) row.scrollIntoView({ block: 'nearest' });
    });
  }

  private pick(entry: HistoryEntry): void {
    this.close();
    this.opts.onPick(entry.sql);
  }

  private note(text: string, error = false): void {
    const el = document.createElement('div');
    el.className = error ? 'qh-note error' : 'qh-note';
    el.textContent = text;
    this.list.replaceChildren(el);
  }

  private renderList(): void {
    if (this.loadError !== null) {
      this.shown = [];
      this.note(`Could not load history: ${this.loadError}`, true);
      return;
    }
    if (!this.loaded) {
      this.shown = [];
      this.note('Loading…');
      return;
    }
    this.shown = filterHistory(this.entries, this.filter.value);
    if (this.entries.length === 0) {
      this.note(`No queries run on ${this.opts.connectionName} yet.`);
      return;
    }
    if (this.shown.length === 0) {
      this.note('No matching queries.');
      return;
    }
    const now = Date.now();
    this.list.replaceChildren(...this.shown.map((entry) => this.renderRow(entry, now)));
    this.applyHighlight();
  }

  private renderRow(entry: HistoryEntry, now: number): HTMLElement {
    const row = document.createElement('div');
    row.className = 'qh-row';
    row.setAttribute('role', 'option');

    const when = document.createElement('span');
    when.className = 'qh-when';
    when.textContent = whenLabel(entry.at, now);
    row.append(when);

    if (entry.source === 'agent') {
      const badge = document.createElement('span');
      badge.className = 'qh-agent';
      badge.textContent = 'agent';
      row.append(badge);
    }

    const sql = document.createElement('span');
    sql.className = 'qh-sql';
    sql.textContent = summaryLine(entry.sql);
    sql.title = entry.sql;

    const outcome = document.createElement('span');
    outcome.className = 'qh-outcome';
    outcome.textContent = outcomeLabel(entry);
    if (entry.error !== null && !entry.cancelled) {
      outcome.classList.add('error');
      outcome.title = entry.error;
    }
    row.append(sql, outcome);

    row.addEventListener('mousemove', () => {
      const at = this.shown.indexOf(entry);
      if (at >= 0 && at !== this.highlight) {
        this.highlight = at;
        this.applyHighlight();
      }
    });
    row.addEventListener('click', (e) => {
      e.stopPropagation();
      this.pick(entry);
    });
    return row;
  }

  private setConfirming(on: boolean): void {
    this.confirming = on;
    this.renderFooter();
    this.place();
    if (!on) this.filter.focus();
  }

  private button(label: string, onClick: () => void, danger = false): HTMLButtonElement {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = danger ? 'qh-button danger' : 'qh-button';
    b.textContent = label;
    b.addEventListener('click', (e) => {
      e.stopPropagation();
      onClick();
    });
    return b;
  }

  private renderFooter(): void {
    // Nothing to clear until the load has produced entries.
    this.footer.hidden = this.entries.length === 0;
    if (this.entries.length === 0) {
      this.footer.replaceChildren();
      return;
    }
    if (!this.confirming) {
      this.footer.replaceChildren(this.button('Clear history', () => this.setConfirming(true)));
      return;
    }
    const n = this.entries.length;
    const text = document.createElement('span');
    text.className = 'qh-confirm';
    text.textContent = `Clear ${n.toLocaleString()} ${n === 1 ? 'query' : 'queries'}?`;
    const clear = this.button('Clear', () => void this.clear(), true);
    this.footer.replaceChildren(text, clear, this.button('Cancel', () => this.setConfirming(false)));
    clear.focus();
  }

  private async clear(): Promise<void> {
    const generation = this.generation;
    try {
      await this.opts.onClear();
    } catch (e) {
      if (generation !== this.generation) return;
      this.confirming = false;
      this.renderFooter();
      this.note(`Could not clear history: ${errorText(e)}`, true);
      this.place();
      this.filter.focus();
      return;
    }
    if (generation !== this.generation) return;
    this.entries = [];
    this.confirming = false;
    this.renderList();
    this.renderFooter();
    this.place();
    this.filter.focus();
  }

  /** Under the anchor, or above it when there is more room there; re-run after the content changes size. */
  private place(): void {
    const popover = this.popover;
    if (!popover) return;
    const rect = this.opts.anchor.getBoundingClientRect();
    const below = window.innerHeight - rect.bottom - 8;
    const above = rect.top - 8;
    popover.style.maxHeight = '';
    const natural = popover.offsetHeight;
    // Prefer below; flip only when the content would not fit there and above offers more.
    const flip = natural > below && above > below;
    const room = Math.max(120, flip ? above : below);
    popover.style.maxHeight = `${room}px`;
    popover.style.left = `${Math.max(0, Math.min(rect.left, window.innerWidth - popover.offsetWidth))}px`;
    const height = Math.min(natural, room);
    popover.style.top = `${flip ? Math.max(0, rect.top - 2 - height) : rect.bottom + 2}px`;
  }
}
