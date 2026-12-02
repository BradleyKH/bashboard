import './hookInstallDialog.css';
import { agentName, isPreviewAgent } from './agentNames';
import type { HookAgentId, HookInstallPreview } from './hookInstall';
import { type EntryChange, entryChanges, hookAction, hookActionVerb, scriptLineLabel } from './hookInstallModel';
import { type DiffRow, diffLines, hunks } from './textDiffModel';

export interface HookInstallDialogCallbacks {
  /** Performs the install; a rejection is shown in the dialog and leaves it open. */
  onConfirm(agent: HookAgentId): Promise<void>;
  /** Dismissed, or closed after a successful install; the caller refocuses the terminal. */
  onClose(): void;
}

/** Modal confirmation for installing one agent's hooks (docs/design/sessions.md section 3.3). */
export class HookInstallDialog {
  private backdrop: HTMLElement | null = null;
  private busy = false;
  private agent: HookAgentId = 'claude';
  private install!: HTMLButtonElement;
  private cancel!: HTMLButtonElement;
  private error!: HTMLElement;
  private onClosed: ((installed: boolean) => void) | undefined;

  constructor(private readonly callbacks: HookInstallDialogCallbacks) {}

  isOpen(): boolean {
    return this.backdrop !== null;
  }

  /**
   * `onClosed`, when given, receives whether the install happened in place of
   * `callbacks.onClose`. `callbacks.onConfirm` still runs either way.
   */
  open(preview: HookInstallPreview, onClosed?: (installed: boolean) => void): void {
    if (this.backdrop) this.close();
    this.busy = false;
    this.agent = preview.agent ?? 'claude';
    const name = agentName(this.agent);
    this.onClosed = onClosed;

    const backdrop = document.createElement('div');
    backdrop.className = 'hook-dialog-backdrop';
    backdrop.addEventListener('mousedown', (e) => {
      if (e.target === backdrop) {
        e.preventDefault();
        this.dismiss();
      }
    });

    const box = document.createElement('div');
    box.className = 'hook-dialog';
    box.tabIndex = -1;
    box.setAttribute('role', 'dialog');
    box.setAttribute('aria-modal', 'true');
    box.addEventListener('keydown', (e) => this.onKey(e));

    const verb = hookActionVerb(hookAction(preview));
    const title = document.createElement('h2');
    title.textContent = `${verb} ${name} hooks`;

    const details: HTMLElement[] = [];
    const scriptLabel = scriptLineLabel(preview);
    if (scriptLabel) details.push(this.line(scriptLabel, preview.scriptPath));
    const updates = Object.keys(preview.updates).length > 0;
    const additions = Object.keys(preview.additions).length > 0;
    if (updates) {
      details.push(this.line('Changes these entries in', preview.settingsPath));
      details.push(...entryChanges(preview.updates, preview.previous).map((c) => this.change(c)));
    }
    if (additions) {
      details.push(this.line('Adds these entries to', preview.settingsPath));
      details.push(...entryChanges(preview.additions).map((c) => this.change(c)));
    }
    if (!updates && !additions) {
      const change = preview.scriptState === 'missing' ? 'written' : 'updated';
      details.push(
        this.line('The hooks in', preview.settingsPath, ` are already in place; only the hook program will be ${change}.`),
      );
    }
    const whole = this.wholeFile(preview);
    if (whole) details.push(whole);
    if (preview.backupPath) details.push(this.line('First saves the file as it is now to', preview.backupPath));
    const body = document.createElement('div');
    body.className = 'hook-dialog-body';
    body.append(...details);

    this.error = document.createElement('div');
    this.error.className = 'hook-dialog-error';
    this.error.hidden = true;

    this.install = document.createElement('button');
    this.install.type = 'button';
    this.install.className = 'hook-dialog-install';
    this.install.textContent = verb;
    this.install.addEventListener('click', () => void this.confirm());

    this.cancel = document.createElement('button');
    this.cancel.type = 'button';
    this.cancel.textContent = 'Cancel';
    this.cancel.addEventListener('click', () => this.dismiss());

    const buttons = document.createElement('div');
    buttons.className = 'hook-dialog-buttons';
    buttons.append(this.cancel, this.install);

    box.append(title, body);
    box.append(this.note("Only Bashboard's own hooks are added or changed; any other hooks you have are left as they are."));
    if (isPreviewAgent(this.agent)) {
      box.append(this.note(`${name} support is a preview.`));
    }
    if (this.agent === 'claude') {
      box.append(this.note('Your status line command keeps working; Bashboard runs it and reads usage limits from its input.'));
    }
    if (this.agent === 'codex') {
      box.append(this.note('Codex will ask you to trust the hook the next time it starts.'));
    }
    box.append(this.error, buttons);
    backdrop.append(box);
    document.body.append(backdrop);
    this.backdrop = backdrop;
    box.focus();
  }

  close(): void {
    this.backdrop?.remove();
    this.backdrop = null;
    this.onClosed = undefined;
  }

  private note(text: string): HTMLElement {
    const p = document.createElement('p');
    p.className = 'hook-dialog-line';
    p.textContent = text;
    return p;
  }

  /** One change under the names of the entries it applies to. */
  private change(c: EntryChange): HTMLElement {
    const wrap = document.createElement('div');
    const keys = document.createElement('p');
    keys.className = 'hook-dialog-keys';
    keys.textContent = c.keys.join(', ');
    wrap.append(keys, this.diff(c.lines));
    return wrap;
  }

  /**
   * The whole file as install rewrites it, folded to the changed lines, so a change outside
   * Bashboard's entries (reformatting, say) cannot go unseen. Null when the file is left alone.
   */
  private wholeFile(preview: HookInstallPreview): HTMLElement | null {
    if (preview.afterText == null) return null;
    const details = document.createElement('details');
    details.className = 'hook-dialog-file';
    const summary = document.createElement('summary');
    summary.textContent = preview.beforeText == null ? 'Show the new file' : 'Show every change to the file';
    details.append(summary, this.diff(hunks(diffLines(preview.beforeText ?? '', preview.afterText))));
    return details;
  }

  private diff(rows: DiffRow[]): HTMLElement {
    const box = document.createElement('div');
    box.className = 'hook-dialog-diff';
    for (const r of rows) {
      const row = document.createElement('div');
      row.className = r.kind;
      if (r.kind === 'gap') {
        row.textContent = `... ${r.lines} unchanged line${r.lines === 1 ? '' : 's'}`;
      } else {
        const mark = r.kind === 'add' ? '+' : r.kind === 'del' ? '-' : ' ';
        row.textContent = `${mark} ${r.text}`;
      }
      box.append(row);
    }
    return box;
  }

  private line(label: string, path: string, after = ''): HTMLElement {
    const p = document.createElement('p');
    p.className = 'hook-dialog-line';
    const code = document.createElement('code');
    code.textContent = path;
    p.append(`${label} `, code, after);
    return p;
  }

  private dismiss(): void {
    if (this.busy) return;
    const onClosed = this.onClosed;
    this.close();
    if (onClosed) onClosed(false);
    else this.callbacks.onClose();
  }

  private async confirm(): Promise<void> {
    if (this.busy || this.install.disabled) return;
    this.setBusy(true);
    this.error.hidden = true;
    try {
      await this.callbacks.onConfirm(this.agent);
    } catch (e) {
      this.setBusy(false);
      this.error.textContent = e instanceof Error ? e.message : String(e);
      this.error.hidden = false;
      return;
    }
    this.busy = false;
    const onClosed = this.onClosed;
    this.close();
    if (onClosed) onClosed(true);
    else this.callbacks.onClose();
  }

  private setBusy(busy: boolean): void {
    this.busy = busy;
    this.install.disabled = busy;
    this.cancel.disabled = busy;
  }

  private onKey(e: KeyboardEvent): void {
    // Keep keys away from the workspace keymap and xterm.
    e.stopPropagation();
    if (e.key === 'Escape') {
      e.preventDefault();
      this.dismiss();
    } else if (e.key === 'Enter' && !(e.target instanceof HTMLButtonElement)) {
      e.preventDefault();
    }
  }
}
