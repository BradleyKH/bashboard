import './commandPinDialog.css';
import './connectionDialog.css';
import { sqliteConnectionForPath, newConnectionId, type Connection, type Tag } from './connectionsModel';
import { connectionsStore, type ConnectionsStore } from './connectionsStore';
import { dbConnect, dbDisconnect, dbPickFile } from './databaseApi';

const TAGS: readonly Tag[] = ['none', 'dev', 'test', 'prod'];

function fileName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? '';
}

function message(e: unknown): string {
  return e instanceof Error ? e.message : typeof e === 'string' ? e : 'unknown error';
}

/**
 * The connection popup (docs/design/database.md section 4.33): creates or edits one saved
 * connection. This step offers SQLite only: name, file, read only, tag, and an optional color.
 * Resolves the saved connection, or null on Escape, Cancel, or an outside click.
 *
 * Test needs the record in connections.json, since the core looks a connection up by id. So Test
 * saves the draft first, and Cancel puts the stored record back as it was (or removes it, for a
 * new one), which keeps Cancel meaning "nothing changed". Save writes the draft too, so the caller
 * need not.
 */
export class ConnectionDialog {
  private backdrop: HTMLElement | null = null;
  private settle: ((conn: Connection | null) => void) | null = null;
  private restoreFocus: HTMLElement | null = null;
  /** The last Test in flight; Cancel waits for it before undoing what it saved. */
  private testing: Promise<void> = Promise.resolve();

  open(initial: Connection | null, store: ConnectionsStore = connectionsStore): Promise<Connection | null> {
    this.finish(null);
    this.restoreFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const original = initial && store.get(initial.id);
    const base: Connection = initial ?? { ...sqliteConnectionForPath(''), id: newConnectionId(), name: '' };
    const isSqlite = base.engine === 'sqlite';
    let color = base.color;
    let wroteDraft = false;

    return new Promise((resolve) => {
      this.settle = resolve;

      const backdrop = document.createElement('div');
      backdrop.className = 'hook-dialog-backdrop';
      backdrop.addEventListener('mousedown', (e) => {
        if (e.target === backdrop) {
          e.preventDefault();
          cancelDialog();
        }
      });

      const box = document.createElement('form');
      box.className = 'hook-dialog command-pin-dialog connection-dialog';
      box.setAttribute('role', 'dialog');
      box.setAttribute('aria-modal', 'true');

      const title = document.createElement('h2');
      title.textContent = initial ? 'Edit connection' : 'New connection';

      // Only SQLite is editable here; a hand-written record of another engine keeps its own
      // option so opening it does not silently turn it into SQLite.
      const engine = this.row('Engine', 'select');
      const option = document.createElement('option');
      option.value = base.engine;
      option.textContent = isSqlite ? 'SQLite' : base.engine;
      engine.control.append(option);
      engine.control.disabled = true;

      const name = this.row('Name', 'input');
      name.control.value = base.name;
      name.control.placeholder = 'Shown in the pane title';

      const file = this.row('File', 'input');
      file.control.value = base.path ?? '';
      file.control.placeholder = 'C:\\data\\app.db';
      file.control.spellcheck = false;
      file.control.classList.add('command-pin-command');
      const browse = document.createElement('button');
      browse.type = 'button';
      browse.textContent = 'Browse';
      file.row.classList.add('connection-dialog-file');
      file.row.append(browse);

      const readOnly = document.createElement('input');
      readOnly.type = 'checkbox';
      readOnly.checked = base.readOnly;
      const readOnlyRow = this.checkRow(readOnly, 'Read only', 'Open the file without write access');

      const tag = this.row('Tag', 'select');
      for (const t of TAGS) {
        const o = document.createElement('option');
        o.value = t;
        o.textContent = t === 'none' ? 'None' : t;
        tag.control.append(o);
      }
      tag.control.value = base.tag;

      const colorRow = document.createElement('div');
      colorRow.className = 'command-pin-field connection-dialog-color';
      const colorText = document.createElement('span');
      colorText.textContent = 'Color';
      const colorInput = document.createElement('input');
      colorInput.type = 'color';
      colorInput.value = /^#[0-9a-f]{6}$/i.test(color ?? '') ? (color as string) : '#4a9eff';
      const colorClear = document.createElement('button');
      colorClear.type = 'button';
      colorClear.textContent = 'Use the tag color';
      const syncColor = (): void => {
        colorInput.classList.toggle('connection-dialog-color-unset', color === undefined);
        colorClear.disabled = color === undefined;
      };
      colorInput.addEventListener('input', () => {
        color = colorInput.value;
        syncColor();
      });
      colorClear.addEventListener('click', () => {
        color = undefined;
        syncColor();
      });
      syncColor();
      const colorControls = document.createElement('span');
      colorControls.className = 'connection-dialog-color-controls';
      colorControls.append(colorInput, colorClear);
      colorRow.append(colorText, colorControls);

      const status = document.createElement('p');
      status.className = 'hook-dialog-line connection-dialog-status';
      status.setAttribute('aria-live', 'polite');

      const cancel = document.createElement('button');
      cancel.type = 'button';
      cancel.textContent = 'Cancel';
      cancel.addEventListener('click', () => cancelDialog());

      const test = document.createElement('button');
      test.type = 'button';
      test.textContent = 'Test';
      test.className = 'connection-dialog-test';

      const save = document.createElement('button');
      save.type = 'submit';
      save.className = 'hook-dialog-install';
      save.textContent = 'Save';

      const draft = (): Connection => {
        const conn: Connection = {
          ...base,
          name: name.control.value.trim(),
          readOnly: readOnly.checked,
          tag: tag.control.value as Tag,
        };
        if (isSqlite) conn.path = file.control.value.trim();
        if (color === undefined) delete conn.color;
        else conn.color = color;
        return conn;
      };
      const complete = (): boolean =>
        name.control.value.trim() !== '' && (!isSqlite || file.control.value.trim() !== '');
      const sync = (): void => {
        save.disabled = !complete();
        test.disabled = file.control.value.trim() === '' && isSqlite;
      };
      for (const el of [name.control, file.control]) el.addEventListener('input', sync);
      sync();

      browse.addEventListener('click', () => {
        browse.disabled = true;
        dbPickFile(file.control.value.trim() || null)
          .then((picked) => {
            if (picked === null) return;
            file.control.value = picked;
            if (name.control.value.trim() === '') name.control.value = fileName(picked);
            sync();
          })
          .catch((e: unknown) => this.report(status, `Could not open the file picker: ${message(e)}`, true))
          .finally(() => {
            browse.disabled = false;
          });
      });

      test.addEventListener('click', () => {
        if (!complete()) {
          this.report(status, 'Enter a name and a file first.', true);
          return;
        }
        test.disabled = true;
        save.disabled = true;
        this.report(status, 'Testing...', false);
        const run = (async (): Promise<void> => {
          const paneId = `conn-test-${Math.random().toString(36).slice(2, 10)}`;
          try {
            wroteDraft = true;
            await store.upsert(draft());
            const info = await dbConnect(paneId, base.id, null);
            this.report(status, `Connected. Server version ${info.serverVersion}.`, false);
          } catch (e) {
            this.report(status, message(e), true);
          } finally {
            await dbDisconnect(paneId).catch(() => {});
          }
        })();
        this.testing = run;
        void run.then(() => {
          if (this.backdrop !== backdrop) return;
          sync();
        });
      });

      const cancelDialog = (): void => {
        const undo = wroteDraft;
        this.finish(null);
        if (!undo) return;
        void this.testing
          .then(() => (original ? store.upsert(original) : store.remove(base.id)))
          .catch((e: unknown) => console.warn('restoring the connection after Cancel failed:', e));
      };

      const buttons = document.createElement('div');
      buttons.className = 'hook-dialog-buttons';
      buttons.append(test, cancel, save);

      box.addEventListener('keydown', (e) => {
        // Keep keys away from the workspace keymap and xterm.
        e.stopPropagation();
        if (e.key === 'Escape') {
          e.preventDefault();
          cancelDialog();
        }
      });
      box.addEventListener('submit', (e) => {
        e.preventDefault();
        if (save.disabled) return;
        const conn = draft();
        save.disabled = true;
        // Wait out a running Test so its save does not land after this one.
        void this.testing
          .then(() => store.upsert(conn))
          .then(() => this.finish(conn))
          .catch((err: unknown) => {
            this.report(status, `Could not save: ${message(err)}`, true);
            sync();
          });
      });

      box.append(title, engine.row, name.row, file.row, readOnlyRow, tag.row, colorRow, status, buttons);
      if (!isSqlite) file.row.hidden = true;
      backdrop.append(box);
      document.body.append(backdrop);
      this.backdrop = backdrop;
      (name.control.value === '' ? name.control : file.control.value === '' ? file.control : name.control).focus();
    });
  }

  private row<K extends 'input' | 'select'>(
    label: string,
    tagName: K,
  ): { row: HTMLElement; control: K extends 'input' ? HTMLInputElement : HTMLSelectElement } {
    const row = document.createElement('label');
    row.className = 'command-pin-field';
    const text = document.createElement('span');
    text.textContent = label;
    const control = document.createElement(tagName) as K extends 'input' ? HTMLInputElement : HTMLSelectElement;
    if (control instanceof HTMLInputElement) control.type = 'text';
    row.append(text, control);
    return { row, control };
  }

  private checkRow(input: HTMLInputElement, label: string, tip: string): HTMLElement {
    const row = document.createElement('label');
    row.className = 'connection-dialog-check';
    row.title = tip;
    const text = document.createElement('span');
    text.textContent = label;
    row.append(input, text);
    return row;
  }

  private report(status: HTMLElement, text: string, isError: boolean): void {
    status.textContent = text;
    status.classList.toggle('hook-dialog-error', isError);
  }

  private finish(conn: Connection | null): void {
    if (!this.backdrop) return;
    this.backdrop.remove();
    this.backdrop = null;
    const settle = this.settle;
    this.settle = null;
    this.restoreFocus?.focus();
    this.restoreFocus = null;
    settle?.(conn);
  }
}
