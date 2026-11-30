import './repoImportDialog.css';
import type { NormalizedProposal } from './connectionProposalModel';
import type { Connection } from './connectionsModel';
import { candidateAction, candidateSummary, emptyText } from './repoImportModel';

/** What the list needs from its owner: the saved connections, and the dialog and the core. */
export interface RepoImportHooks {
  saved: () => readonly Connection[];
  /** Opens the connection dialog for one candidate; null when the user cancelled it. */
  pick: (p: NormalizedProposal) => Promise<Connection | null>;
  /** Tells the core the outcome of one candidate (null: not saved). */
  settle: (p: NormalizedProposal, saved: Connection | null) => Promise<void>;
}

interface Row {
  p: NormalizedProposal;
  button: HTMLButtonElement;
  state: HTMLElement;
  /** The candidate was saved and settled; a settled one is not settled again on close. */
  settled: boolean;
}

/**
 * The candidates a repo scan found (docs/design/database.md section 4.33): each row opens the
 * connection dialog prefilled, as Add, or as Update when a saved connection already points at the
 * same server. The list stays open so several can be taken in turn; closing it settles every
 * candidate not saved as cancelled, so the core drops the passwords it held for them.
 */
export class RepoImportDialog {
  private backdrop: HTMLElement | null = null;
  private done: (() => void) | null = null;
  private restoreFocus: HTMLElement | null = null;
  private busy = false;
  private rows: Row[] = [];
  private hooks: RepoImportHooks | null = null;

  isOpen(): boolean {
    return this.backdrop !== null;
  }

  /** Resolves once the list is closed and every unsaved candidate is settled. */
  open(root: string | null, candidates: readonly NormalizedProposal[], hooks: RepoImportHooks): Promise<void> {
    this.hooks = hooks;
    this.restoreFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    return new Promise((resolve) => {
      this.done = resolve;

      const backdrop = document.createElement('div');
      backdrop.className = 'hook-dialog-backdrop';
      backdrop.addEventListener('mousedown', (e) => {
        if (e.target === backdrop) {
          e.preventDefault();
          void this.close();
        }
      });

      const box = document.createElement('div');
      box.className = 'hook-dialog repo-import';
      box.setAttribute('role', 'dialog');
      box.setAttribute('aria-modal', 'true');
      box.tabIndex = -1;

      const title = document.createElement('h2');
      title.textContent = 'Import from repo';
      box.append(title);

      this.rows = [];
      if (candidates.length === 0) {
        const empty = document.createElement('p');
        empty.className = 'hook-dialog-line';
        empty.textContent = emptyText(root);
        box.append(empty);
      } else {
        const hint = document.createElement('p');
        hint.className = 'hook-dialog-line';
        hint.textContent = 'Pick one to review it in the connection dialog before it is saved.';
        const list = document.createElement('div');
        list.className = 'repo-import-list';
        const saved = hooks.saved();
        for (const p of candidates) list.append(this.row(p, candidateAction(p, saved)));
        box.append(hint, list);
      }

      const close = document.createElement('button');
      close.type = 'button';
      close.textContent = 'Close';
      close.addEventListener('click', () => void this.close());
      const buttons = document.createElement('div');
      buttons.className = 'hook-dialog-buttons';
      buttons.append(close);
      box.append(buttons);

      box.addEventListener('keydown', (e) => {
        // Keep keys away from the workspace keymap and xterm.
        e.stopPropagation();
        if (e.key === 'Escape') {
          e.preventDefault();
          void this.close();
        }
      });

      backdrop.append(box);
      document.body.append(backdrop);
      this.backdrop = backdrop;
      (this.rows[0]?.button ?? close).focus();
    });
  }

  private row(p: NormalizedProposal, action: 'add' | 'update'): HTMLElement {
    const summary = candidateSummary(p);
    const el = document.createElement('div');
    el.className = 'repo-import-row';

    const text = document.createElement('div');
    text.className = 'repo-import-text';
    const name = document.createElement('div');
    name.className = 'repo-import-name';
    name.textContent = summary.name;
    const detail = document.createElement('div');
    detail.className = 'repo-import-detail';
    detail.textContent = summary.detail;
    text.append(name, detail);
    if (summary.source) {
      const source = document.createElement('div');
      source.className = 'repo-import-detail';
      source.textContent = summary.source;
      text.append(source);
    }

    const state = document.createElement('span');
    state.className = 'repo-import-state';
    state.textContent = p.passwordFound ? 'password found' : '';
    state.hidden = !p.passwordFound;

    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'repo-import-action';
    button.textContent = action === 'update' ? 'Update' : 'Add';
    button.title = action === 'update' ? 'Update the saved connection for this server' : 'Add this connection';

    const row: Row = { p, button, state, settled: false };
    button.addEventListener('click', () => void this.take(row));
    this.rows.push(row);
    el.append(text, state, button);
    return el;
  }

  private async take(row: Row): Promise<void> {
    const hooks = this.hooks;
    if (!hooks || this.busy || row.settled) return;
    this.setBusy(true);
    try {
      const saved = await hooks.pick(row.p);
      if (saved) {
        row.settled = true;
        await hooks.settle(row.p, saved);
        row.state.textContent = `saved as ${saved.name}`;
        row.state.hidden = false;
        row.button.hidden = true;
      }
    } finally {
      this.setBusy(false);
    }
  }

  private setBusy(busy: boolean): void {
    this.busy = busy;
    for (const r of this.rows) r.button.disabled = busy;
  }

  /** A pick in progress holds the list open: its connection dialog sits on top and settles first. */
  private async close(): Promise<void> {
    if (!this.backdrop || this.busy) return;
    this.backdrop.remove();
    this.backdrop = null;
    const hooks = this.hooks;
    const rows = this.rows;
    const done = this.done;
    this.hooks = null;
    this.rows = [];
    this.done = null;
    for (const r of rows) {
      if (!r.settled) await hooks?.settle(r.p, null);
    }
    this.restoreFocus?.focus();
    this.restoreFocus = null;
    done?.();
  }
}
