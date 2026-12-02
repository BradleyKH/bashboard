import './rowViewer.css';
import { copyText } from './copyText';
import type { Cell, ColumnInfo } from './databaseModel';
import { rowFields, rowJson } from './rowViewerModel';

/**
 * The Database pane's row viewer (docs/design/database.md section 4.33): one result row laid out
 * vertically, column name and type beside the value, with Copy as JSON and previous/next. It holds
 * no grid state: `rowAt` maps a displayed index (the grid's order, after sorting and filtering) to
 * that row, or null past either end, and the viewer steps by asking for the neighbor. Values are
 * set as text, never parsed as HTML.
 */
export class RowViewer {
  private backdrop: HTMLElement | null = null;
  private restoreFocus: HTMLElement | null = null;

  constructor(
    private readonly columns: ColumnInfo[],
    private readonly rowAt: (displayIndex: number) => Cell[] | null,
    /** Called with the new displayed index after each step, so the opener can follow along. */
    private readonly onStep?: (displayIndex: number) => void,
  ) {}

  /** Opens at the displayed row `displayIndex` (0-based); does nothing when there is no such row. */
  open(displayIndex: number): void {
    const first = this.rowAt(displayIndex);
    if (first === null) return;
    this.close();
    this.restoreFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;

    let index = displayIndex;
    let row = first;

    const backdrop = document.createElement('div');
    backdrop.className = 'hook-dialog-backdrop';
    backdrop.addEventListener('mousedown', (e) => {
      if (e.target === backdrop) {
        e.preventDefault();
        this.close();
      }
    });

    const box = document.createElement('div');
    box.className = 'hook-dialog row-viewer';
    box.setAttribute('role', 'dialog');
    box.setAttribute('aria-modal', 'true');
    box.tabIndex = -1;

    const title = document.createElement('h2');
    const list = document.createElement('div');
    list.className = 'row-viewer-list';
    list.tabIndex = 0;

    const button = (label: string): HTMLButtonElement => {
      const b = document.createElement('button');
      b.type = 'button';
      b.textContent = label;
      return b;
    };
    const prev = button('Previous');
    const next = button('Next');
    const copy = button('Copy as JSON');
    const close = button('Close');
    close.classList.add('hook-dialog-install');
    close.addEventListener('click', () => this.close());
    const buttons = document.createElement('div');
    buttons.className = 'hook-dialog-buttons';
    buttons.append(prev, next, copy, close);

    const render = (): void => {
      title.textContent = `Row ${index + 1}`;
      list.replaceChildren();
      for (const field of rowFields(this.columns, row)) {
        const name = document.createElement('div');
        name.className = 'row-viewer-name';
        const label = document.createElement('span');
        label.textContent = field.name === '' ? '(unnamed column)' : field.name;
        const type = document.createElement('span');
        type.className = 'row-viewer-type';
        type.textContent = field.typeName;
        name.append(label, type);

        const value = document.createElement('div');
        value.className = 'row-viewer-value';
        if (field.isNull) {
          value.classList.add('is-null');
          value.textContent = 'NULL';
        } else if (field.isEmpty) {
          value.classList.add('is-empty');
        } else {
          value.textContent = field.text;
        }
        if (field.cut) {
          const mark = document.createElement('span');
          mark.className = 'row-viewer-cut';
          mark.textContent = 'cut';
          mark.title = 'Only the start of this value is loaded; open the cell for the full value';
          value.append(mark);
        }
        list.append(name, value);
      }
      list.scrollTop = 0;
      prev.disabled = this.rowAt(index - 1) === null;
      next.disabled = this.rowAt(index + 1) === null;
    };

    const step = (delta: number): void => {
      const neighbor = this.rowAt(index + delta);
      if (neighbor === null) return;
      index += delta;
      row = neighbor;
      render();
      this.onStep?.(index);
    };

    prev.addEventListener('click', () => step(-1));
    next.addEventListener('click', () => step(1));
    copy.addEventListener('click', () => void copyText(rowJson(this.columns, row), 'row as JSON'));

    box.addEventListener('keydown', (e) => {
      // Keep keys away from the grid, the workspace keymap, and xterm.
      e.stopPropagation();
      const delta =
        e.key === 'ArrowUp' || e.key === 'PageUp' ? -1 : e.key === 'ArrowDown' || e.key === 'PageDown' ? 1 : 0;
      if (e.key === 'Escape') {
        e.preventDefault();
        this.close();
      } else if (delta !== 0) {
        e.preventDefault();
        step(delta);
      }
    });

    render();
    box.append(title, list, buttons);
    backdrop.append(box);
    document.body.append(backdrop);
    this.backdrop = backdrop;
    list.focus();
  }

  close(): void {
    if (!this.backdrop) return;
    this.backdrop.remove();
    this.backdrop = null;
    this.restoreFocus?.focus();
    this.restoreFocus = null;
  }
}
