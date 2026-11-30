import './resultGrid.css';
import { copyText } from './copyText';
import { cellText, type Cell } from './databaseModel';
import { viewerText } from './resultGridModel';

/** A cell's full value from the core; binary values come back as hex. */
export interface FullCellValue {
  text: string | null;
  binary: boolean;
}

export interface CellViewerOptions {
  /** The column name, shown as the title. */
  column: string;
  typeName: string;
  /** A JSON column, whose text is pretty-printed. */
  json: boolean;
  /** The row's position as displayed, 1-based in the subtitle. */
  displayRow: number;
  cell: Cell;
  /** Fetches the full value of a cut cell; without it, a cut cell shows its kept part. */
  load?: () => Promise<FullCellValue>;
}

/**
 * The Database pane's cell viewer (docs/design/database.md section 4.33): a cell's full value,
 * pretty-printed when JSON, with Copy. Values are set as text, never parsed as HTML.
 */
export class CellViewer {
  private backdrop: HTMLElement | null = null;
  private restoreFocus: HTMLElement | null = null;
  // Bumped on every open and close, so a slow load does not fill a later viewer.
  private generation = 0;

  open(options: CellViewerOptions): void {
    this.close();
    const generation = ++this.generation;
    this.restoreFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;

    const backdrop = document.createElement('div');
    backdrop.className = 'hook-dialog-backdrop';
    backdrop.addEventListener('mousedown', (e) => {
      if (e.target === backdrop) {
        e.preventDefault();
        this.close();
      }
    });

    const box = document.createElement('div');
    box.className = 'hook-dialog cell-viewer';
    box.setAttribute('role', 'dialog');
    box.setAttribute('aria-modal', 'true');
    box.tabIndex = -1;

    const title = document.createElement('h2');
    title.textContent = options.column === '' ? '(unnamed column)' : options.column;
    const meta = document.createElement('p');
    meta.className = 'hook-dialog-line cell-viewer-meta';

    const body = document.createElement('pre');
    body.className = 'cell-viewer-body';
    body.tabIndex = 0;

    const copy = document.createElement('button');
    copy.type = 'button';
    copy.textContent = 'Copy';
    copy.disabled = true;
    const close = document.createElement('button');
    close.type = 'button';
    close.className = 'hook-dialog-install';
    close.textContent = 'Close';
    close.addEventListener('click', () => this.close());

    const buttons = document.createElement('div');
    buttons.className = 'hook-dialog-buttons';
    buttons.append(copy, close);

    let copyValue: string | null = null;
    copy.addEventListener('click', () => {
      if (copyValue !== null) void copyText(copyValue, 'value');
    });

    const show = (value: FullCellValue, note: string | null): void => {
      const parts = [options.typeName || 'unknown type', `row ${options.displayRow + 1}`];
      if (value.text === null) {
        body.textContent = 'NULL';
        body.classList.add('cell-viewer-null');
        copyValue = null;
      } else {
        const shown = value.binary ? { text: value.text, pretty: false } : viewerText(value.text, options.json);
        body.textContent = shown.text;
        copyValue = shown.text;
        parts.push(value.binary ? `binary, ${value.text.length / 2} bytes as hex` : `${value.text.length.toLocaleString('en-US')} characters`);
        if (shown.pretty) parts.push('JSON, formatted');
      }
      if (note) parts.push(note);
      meta.textContent = parts.join(' · ');
      copy.disabled = copyValue === null;
    };

    const cell = options.cell;
    if (cell !== null && typeof cell === 'object') {
      if (options.load) {
        meta.textContent = 'Loading the full value...';
        body.textContent = cell.cut;
        options.load().then(
          (value) => {
            if (generation === this.generation) show(value, null);
          },
          (err) => {
            if (generation !== this.generation) return;
            show({ text: cell.cut, binary: cell.binary }, `could not load the full value: ${String(err)}`);
          },
        );
      } else {
        show({ text: cell.cut, binary: cell.binary }, `cut from ${cell.fullLength.toLocaleString('en-US')}`);
      }
    } else {
      show({ text: cell === null ? null : cellText(cell), binary: false }, null);
    }

    box.addEventListener('keydown', (e) => {
      // Keep keys away from the grid, the workspace keymap, and xterm.
      e.stopPropagation();
      if (e.key === 'Escape') {
        e.preventDefault();
        this.close();
      }
    });

    box.append(title, meta, body, buttons);
    backdrop.append(box);
    document.body.append(backdrop);
    this.backdrop = backdrop;
    body.focus();
  }

  close(): void {
    this.generation++;
    if (!this.backdrop) return;
    this.backdrop.remove();
    this.backdrop = null;
    this.restoreFocus?.focus();
    this.restoreFocus = null;
  }
}
