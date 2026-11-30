import './writeConfirmDialog.css';
import type { Confirmation, ConfirmReason } from './writeClassifier';
import { bandColor } from './titleStrip';

export interface ConfirmWritesOptions {
  connectionName: string;
  /** The connection's tag; `none` shows no tag chip. */
  tag: string;
  /** The connection's own color, which wins over the tag's for the band. */
  color?: string;
  /** The flagged statements with why each was flagged, in script order. */
  statements: Confirmation[];
}

// Statements are shown trimmed so one long script cannot push the buttons off screen; the full
// text still runs, this only limits what the dialog displays.
const MAX_LINES = 6;
const MAX_LINE_CHARS = 160;

const REASONS: Record<ConfirmReason, (keyword: string) => string> = {
  'no-where': (k) => `${k || 'Statement'} with no WHERE`,
  destructive: (k) => `${k || 'Statement'} changes or removes schema`,
  write: (k) => `${k || 'Statement'} writes to a guarded connection`,
};

/** The statement's first few lines, each capped, with an ellipsis when something was cut. */
export function trimStatement(text: string): string {
  const lines = text.trim().split(/\r?\n/);
  const shown = lines.slice(0, MAX_LINES).map((l) => (l.length > MAX_LINE_CHARS ? `${l.slice(0, MAX_LINE_CHARS)}...` : l));
  if (lines.length > MAX_LINES) shown.push('...');
  return shown.join('\n');
}

let active: { backdrop: HTMLElement; settle: (ok: boolean) => void } | null = null;

/**
 * The write confirmation popup (docs/design/database.md section 4.33): names the connection with
 * its tag color band, lists each flagged statement, and asks before the script runs. Resolves
 * true only on Run; Cancel, Escape, and an outside click resolve false. Cancel has the initial
 * focus, so a stray Enter does not run a write. Opening a second one cancels the first.
 */
export function confirmWrites(options: ConfirmWritesOptions): Promise<boolean> {
  active?.settle(false);
  const restoreFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;

  return new Promise((resolve) => {
    const backdrop = document.createElement('div');
    backdrop.className = 'hook-dialog-backdrop';

    const finish = (ok: boolean): void => {
      if (active?.backdrop !== backdrop) return;
      active = null;
      backdrop.remove();
      restoreFocus?.focus();
      resolve(ok);
    };
    active = { backdrop, settle: finish };

    backdrop.addEventListener('mousedown', (e) => {
      if (e.target === backdrop) {
        e.preventDefault();
        finish(false);
      }
    });

    const box = document.createElement('div');
    box.className = 'hook-dialog write-confirm-dialog';
    box.setAttribute('role', 'alertdialog');
    box.setAttribute('aria-modal', 'true');

    const band = document.createElement('div');
    band.className = 'write-confirm-band';
    const color = bandColor(options.tag, options.color);
    if (color) band.style.background = color;
    else band.hidden = true;

    const count = options.statements.length;
    const title = document.createElement('h2');
    title.textContent = count === 1 ? 'Run this statement?' : `Run these ${count} statements?`;

    const connection = document.createElement('p');
    connection.className = 'hook-dialog-line write-confirm-connection';
    const name = document.createElement('strong');
    name.textContent = options.connectionName;
    connection.append('Connection ', name);
    if (options.tag !== 'none') {
      const chip = document.createElement('span');
      chip.className = 'write-confirm-tag';
      chip.textContent = options.tag;
      if (color) chip.style.color = color;
      connection.append(' ', chip);
    }

    const list = document.createElement('ul');
    list.className = 'write-confirm-list';
    for (const { statement, reason } of options.statements) {
      const item = document.createElement('li');
      const why = document.createElement('div');
      why.className = 'write-confirm-reason';
      why.textContent = REASONS[reason](statement.keyword);
      const sql = document.createElement('pre');
      sql.className = 'hook-dialog-json write-confirm-sql';
      sql.textContent = trimStatement(statement.text);
      item.append(why, sql);
      list.append(item);
    }

    const note = document.createElement('p');
    note.className = 'hook-dialog-line write-confirm-note';
    note.textContent =
      "This check reads only each statement's first keyword and a few shapes, so it can miss a write " +
      'hidden in a function or dynamic SQL, and it can flag a statement that is harmless.';

    const cancel = document.createElement('button');
    cancel.type = 'button';
    cancel.textContent = 'Cancel';
    cancel.addEventListener('click', () => finish(false));

    const run = document.createElement('button');
    run.type = 'button';
    run.className = 'hook-dialog-install';
    run.textContent = 'Run';
    run.addEventListener('click', () => finish(true));

    const buttons = document.createElement('div');
    buttons.className = 'hook-dialog-buttons';
    buttons.append(cancel, run);

    box.addEventListener('keydown', (e) => {
      // Keep keys away from the workspace keymap and xterm.
      e.stopPropagation();
      if (e.key === 'Escape') {
        e.preventDefault();
        finish(false);
      } else if (e.key === 'Tab') {
        // Two buttons are the only stops, so Tab just alternates between them.
        e.preventDefault();
        (document.activeElement === cancel ? run : cancel).focus();
      }
    });

    box.append(band, title, connection, list, note, buttons);
    backdrop.append(box);
    document.body.append(backdrop);
    cancel.focus();
  });
}
