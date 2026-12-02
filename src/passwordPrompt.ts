import './commandPinDialog.css';
import './passwordPrompt.css';
import type { Connection } from './connectionsModel';

export interface PasswordPromptResult {
  password: string;
  /** Save password was checked: the caller stores it with `dbSetPassword`. */
  save: boolean;
}

/**
 * The password asked for on connect (docs/design/database.md section 4.33, "Password prompt"): a
 * small modal naming the connection, with Save password and an optional error line for a password
 * the server refused. Resolves the typed password, or null on Escape, Cancel, or an outside
 * click. It keeps nothing: the field is emptied on every way out.
 */
export class PasswordPrompt {
  private backdrop: HTMLElement | null = null;
  private input: HTMLInputElement | null = null;
  private settle: ((result: PasswordPromptResult | null) => void) | null = null;
  private restoreFocus: HTMLElement | null = null;

  isOpen(): boolean {
    return this.backdrop !== null;
  }

  /** `error` is shown above the field, as for `bashboard:auth-failed` (the server's message). */
  open(
    conn: Pick<Connection, 'name' | 'user' | 'host'>,
    error: string | null = null,
  ): Promise<PasswordPromptResult | null> {
    this.finish(null);
    this.restoreFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    return new Promise((resolve) => {
      this.settle = resolve;

      const backdrop = document.createElement('div');
      backdrop.className = 'hook-dialog-backdrop';
      backdrop.addEventListener('mousedown', (e) => {
        if (e.target === backdrop) {
          e.preventDefault();
          this.finish(null);
        }
      });

      const box = document.createElement('form');
      box.className = 'hook-dialog password-prompt';
      box.setAttribute('role', 'dialog');
      box.setAttribute('aria-modal', 'true');

      const title = document.createElement('h2');
      title.textContent = `Password for ${conn.name}`;

      const who = document.createElement('p');
      who.className = 'hook-dialog-line';
      const user = conn.user?.trim();
      const host = conn.host?.trim();
      who.textContent = user && host ? `${user} on ${host}` : user || host || '';
      who.hidden = who.textContent === '';

      const errorLine = document.createElement('p');
      errorLine.className = 'hook-dialog-line hook-dialog-error';
      errorLine.textContent = error ?? '';
      errorLine.hidden = !error;

      const row = document.createElement('label');
      row.className = 'command-pin-field';
      const text = document.createElement('span');
      text.textContent = 'Password';
      const input = document.createElement('input');
      input.type = 'password';
      input.autocomplete = 'new-password';
      input.spellcheck = false;
      row.append(text, input);
      this.input = input;

      const save = document.createElement('input');
      save.type = 'checkbox';
      const saveRow = document.createElement('label');
      saveRow.className = 'password-prompt-check';
      saveRow.title = 'Keep the password in the credential store';
      const saveText = document.createElement('span');
      saveText.textContent = 'Save password';
      saveRow.append(save, saveText);

      const cancel = document.createElement('button');
      cancel.type = 'button';
      cancel.textContent = 'Cancel';
      cancel.addEventListener('click', () => this.finish(null));

      const connect = document.createElement('button');
      connect.type = 'submit';
      connect.className = 'hook-dialog-install';
      connect.textContent = 'Connect';

      const buttons = document.createElement('div');
      buttons.className = 'hook-dialog-buttons';
      buttons.append(cancel, connect);

      box.addEventListener('keydown', (e) => {
        // Keep keys away from the workspace keymap and xterm.
        e.stopPropagation();
        if (e.key === 'Escape') {
          e.preventDefault();
          this.finish(null);
        }
      });
      box.addEventListener('submit', (e) => {
        e.preventDefault();
        const password = input.value;
        // The credential store refuses an empty password, so an empty one is only ever used once.
        this.finish({ password, save: save.checked && password !== '' });
      });

      box.append(title, who, errorLine, row, saveRow, buttons);
      backdrop.append(box);
      document.body.append(backdrop);
      this.backdrop = backdrop;
      input.focus();
    });
  }

  private finish(result: PasswordPromptResult | null): void {
    if (!this.backdrop) return;
    if (this.input) this.input.value = '';
    this.input = null;
    this.backdrop.remove();
    this.backdrop = null;
    const settle = this.settle;
    this.settle = null;
    this.restoreFocus?.focus();
    this.restoreFocus = null;
    settle?.(result);
  }
}
