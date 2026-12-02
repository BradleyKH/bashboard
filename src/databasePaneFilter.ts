import type { Cell } from './databaseModel';
import { filterOrder } from './resultGridModel';

export interface ResultFilterOptions {
  /** The text changed by typing or by Esc clearing it. */
  onChange: (text: string) => void;
  /** Esc on an already empty input: focus goes back to the results. */
  onLeave: () => void;
}

/**
 * The Database pane's "Filter rows" input in the results header (docs/design/database.md section
 * 4.33). It holds no per-result state: the pane keeps each result tab's text and sets it here
 * when the tab is shown.
 */
export class ResultFilter {
  readonly input: HTMLInputElement;

  constructor(opts: ResultFilterOptions) {
    const input = document.createElement('input');
    // Not type "search": Chromium's own Esc handling on it would clear the text before the second Esc could leave.
    input.type = 'text';
    input.className = 'db-filter';
    input.placeholder = 'Filter rows';
    input.spellcheck = false;
    input.title = 'Show only rows with a cell containing this text, ignoring case (Esc clears)';
    input.setAttribute('aria-label', 'Filter the result rows');
    input.addEventListener('input', () => opts.onChange(input.value));
    input.addEventListener('keydown', (e) => {
      if (e.key !== 'Escape' || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) return;
      e.preventDefault();
      e.stopPropagation();
      if (input.value !== '') {
        input.value = '';
        opts.onChange('');
      } else {
        opts.onLeave();
      }
    });
    this.input = input;
  }

  /** Shows `text` without reporting a change; leaves the caret alone when it is already there. */
  set(text: string): void {
    if (this.input.value !== text) this.input.value = text;
  }

  focus(): void {
    this.input.focus();
    this.input.select();
  }
}

/** The rows the JSON view shows: those the grid's filter keeps, in arrival order. */
export function filteredRows(rows: Cell[][], text: string): Cell[][] {
  if (text.trim() === '') return rows;
  return filterOrder(rows, rows.map((_, i) => i), text).map((i) => rows[i]);
}
