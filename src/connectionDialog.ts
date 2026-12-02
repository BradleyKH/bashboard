import './commandPinDialog.css';
import './connectionDialog.css';
import { ConfirmDialog } from './confirmDialog';
import { hasPlaceholder, presetById, presetsForEngine } from './connectionPresets';
import {
  authOptions,
  defaultPort,
  defaultTlsMode,
  newConnectionId,
  sqliteConnectionForPath,
  validateConnection,
  type Auth,
  type Connection,
  type ConnectionErrors,
  type ConnectionField,
  type Engine,
  type Tag,
  type TlsMode,
} from './connectionsModel';
import { mergeForUpdate } from './connectionProposalModel';
import { connectionsStore, type ConnectionsStore } from './connectionsStore';
import {
  NEEDS_FILE_PERMISSION,
  NEEDS_PASSWORD,
  authFailedDetail,
  dbClearPassword,
  dbConnect,
  dbDisconnect,
  dbPickFile,
  dbProposalAttach,
  dbSetPassword,
} from './databaseApi';
import { saveSetting } from './settings';

const TAGS: readonly Tag[] = ['none', 'dev', 'test', 'prod'];

const ENGINE_LABELS: Record<Engine, string> = {
  postgres: 'PostgreSQL',
  sqlserver: 'SQL Server',
  sqlite: 'SQLite',
  mysql: 'MySQL (not supported yet)',
};

const AUTH_LABELS: Record<Auth, string> = {
  password: 'Password',
  integrated: 'Windows authentication',
  tokenCommand: 'Token command',
  none: 'None',
};

const TLS_LABELS: Record<TlsMode, string> = {
  disable: 'Disable',
  prefer: 'Prefer (encrypt when offered, no certificate check)',
  require: 'Require (encrypt, no certificate check)',
  verify: 'Verify (encrypt and check the certificate)',
};

const READ_ONLY_NOTES: Record<Engine, string> = {
  sqlite: 'Opens the file without write access.',
  postgres: 'Sets default_transaction_read_only, which stops accidental writes but which a query can turn off.',
  sqlserver:
    'SQL Server has no read-only session, so this confirms every write instead. For a real guarantee, sign in with a login that has only read rights.',
  mysql: '',
};

const FIELD_ORDER: readonly ConnectionField[] = ['name', 'path', 'host', 'port', 'user', 'auth', 'tokenCommand'];

function fileName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? '';
}

function message(e: unknown): string {
  return e instanceof Error ? e.message : typeof e === 'string' ? e : 'unknown error';
}

function option(value: string, text: string): HTMLOptionElement {
  const o = document.createElement('option');
  o.value = value;
  o.textContent = text;
  return o;
}

/** What the dialog knows about a proposed connection (`bb db add`, a repo import). */
export interface DraftOptions {
  /** The core's handle on the proposal; empty for a candidate it is not holding. */
  proposalId?: string;
  /** The core holds the password; the dialog never sees it. */
  passwordFound?: boolean;
  /** Settings of the source the parser left out. */
  ignored?: string[];
  source?: string;
  engineGuessed?: boolean;
  /** A saved connection the draft duplicates: the dialog updates it in place. */
  existing?: Connection;
}

/**
 * Takes a connection string typed into a new connection's dialog to the proposal flow. It calls
 * `handOff` once the string parsed, and the dialog closes to make way; a rejection before that is
 * the parser's message, which the dialog shows and stays open. Resolves the saved connection.
 */
export type ConnectionStringHandler = (
  text: string,
  engine: 'postgres' | 'sqlserver',
  handOff: () => void,
) => Promise<Connection | null>;

/**
 * Asks before the password goes to a file on Linux with no keyring, and records the answer in
 * settings so it is asked once. False when the user declines.
 */
export async function askFileCredentials(): Promise<boolean> {
  const ok = await new ConfirmDialog().open({
    title: 'Store the password in a file?',
    body: [
      'No keyring is running, so the password can only be kept in a file that only you can read, in Bashboard\'s config folder.',
    ],
    confirmLabel: 'Allow',
  });
  if (!ok) return false;
  await saveSetting(['linux', 'allowFileCredentials'], true);
  return true;
}

function note(className = ''): HTMLParagraphElement {
  const p = document.createElement('p');
  p.className = `hook-dialog-line connection-dialog-note ${className}`.trim();
  return p;
}

interface Field<C extends HTMLElement> {
  row: HTMLElement;
  control: C;
}

/**
 * The connection popup (docs/design/database.md section 4.33): creates or edits one saved
 * connection of any engine (docs/design/proposals/database-pane.md, "Connections"). Resolves the
 * saved connection, or null on Escape, Cancel, or an outside click.
 *
 * Test needs the record in connections.json, since the core looks a connection up by id. So Test
 * saves the draft first, and Cancel puts the stored record back as it was (or removes it, for a
 * new one), which keeps Cancel meaning "nothing changed". Save writes the draft too, so the caller
 * need not.
 *
 * A typed password goes to the core only, as `dbConnect`'s argument on Test or `dbSetPassword`'s
 * on Save with Save password checked; it is never part of the record. A proposal's found password
 * is the exception to typing: the core holds it, Test attaches it to the draft's id first, and
 * the proposal's settle (connectionProposal.ts) stores it, so the dialog sends none.
 */
export class ConnectionDialog {
  private backdrop: HTMLElement | null = null;
  private settle: ((conn: Connection | null) => void) | null = null;
  private restoreFocus: HTMLElement | null = null;
  /** The last Test in flight; Cancel waits for it before undoing what it saved. */
  private testing: Promise<void> = Promise.resolve();

  /**
   * New connection (SQLite to start) when `initial` is null; otherwise edits that saved connection.
   * With `fromString`, a new connection's dialog offers a Connection string field to fill it from.
   */
  open(
    initial: Connection | null,
    store: ConnectionsStore = connectionsStore,
    fromString?: ConnectionStringHandler,
  ): Promise<Connection | null> {
    if (initial) return this.show(initial, store.get(initial.id) ?? null, true, store);
    const blank: Connection = { ...sqliteConnectionForPath(''), id: newConnectionId(), name: '' };
    return this.show(blank, null, false, store, {}, fromString);
  }

  /**
   * New connection prefilled from an unsaved `draft` (a discovered server or file, or a proposal
   * from the core). With `options.existing` it instead updates that saved connection, keeping
   * what the draft cannot know.
   */
  openDraft(
    draft: Connection,
    options: DraftOptions = {},
    store: ConnectionsStore = connectionsStore,
  ): Promise<Connection | null> {
    const { existing } = options;
    if (existing) return this.show(mergeForUpdate(existing, draft), existing, true, store, options);
    // Cancel removes a new record by id, so a draft must not reuse a saved one's.
    const id = store.get(draft.id) ? newConnectionId() : draft.id;
    return this.show({ ...draft, id, tls: { ...draft.tls } }, null, false, store, options);
  }

  private show(
    base: Connection,
    original: Connection | null,
    editing: boolean,
    store: ConnectionsStore,
    proposal: DraftOptions = {},
    fromString?: ConnectionStringHandler,
  ): Promise<Connection | null> {
    this.finish(null);
    this.restoreFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    let color = base.color;
    let wroteDraft = false;
    let attempted = false;
    // A new connection's TLS mode follows the host (loopback or not) until the user picks one.
    let tlsTouched = editing;
    let engine: Engine = base.engine;
    const hadSavedPassword = !!original && original.auth === 'password' && original.savePassword;
    // The core holds a found password and stores it when the proposal settles, so the dialog
    // neither asks for one nor sends one.
    const found = proposal.passwordFound === true;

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
      box.noValidate = true;

      const title = document.createElement('h2');
      title.textContent = proposal.existing ? 'Update connection' : editing ? 'Edit connection' : 'New connection';

      const intro: HTMLElement[] = [];
      if (proposal.source) {
        const line = note();
        line.textContent = proposal.source;
        intro.push(line);
      }
      if (proposal.engineGuessed) {
        const line = note();
        line.textContent = 'The engine was guessed from the connection string. Check it before saving.';
        intro.push(line);
      }
      if (proposal.ignored && proposal.ignored.length > 0) {
        const line = note();
        line.textContent = `Left out: ${proposal.ignored.join(', ')}`;
        intro.push(line);
      }

      const fields = document.createElement('div');
      fields.className = 'connection-dialog-fields';
      const errorEls: Partial<Record<ConnectionField, HTMLElement>> = {};

      // A pasted string goes to the core and comes back as a proposal, so its password is held
      // there like a `bb db add` one instead of being copied into this form's Password field.
      const connString = fromString ? this.field('Connection string', 'input') : null;
      if (connString) {
        connString.control.placeholder = 'Server=...;Database=...  or  postgres://...';
        connString.control.spellcheck = false;
        connString.control.autocomplete = 'off';
        connString.control.classList.add('command-pin-command');
        connString.row.title = 'Paste a SQL Server or PostgreSQL connection string to fill in the fields';
      }
      const fillButton = connString ? this.overlayButton(connString.row, 'Fill in') : null;

      // Engine. MySQL is listed only for a record that already has it, so opening one does not
      // silently turn it into another engine.
      const engineField = this.field('Engine', 'select');
      const engines: Engine[] = ['postgres', 'sqlserver', 'sqlite'];
      if (base.engine === 'mysql') engines.push('mysql');
      for (const e of engines) engineField.control.append(option(e, ENGINE_LABELS[e]));
      engineField.control.value = base.engine;

      const name = this.field('Name', 'input', errorEls, 'name');
      name.control.value = base.name;
      name.control.placeholder = 'Shown in the pane title';

      // SQLite: the file.
      const file = this.field('File', 'input', errorEls, 'path');
      file.control.value = base.path ?? '';
      file.control.placeholder = 'C:\\data\\app.db';
      file.control.spellcheck = false;
      file.control.classList.add('command-pin-command');
      const browse = this.browseButton(file.row);

      // Servers: where and who.
      const host = this.field('Host', 'input', errorEls, 'host');
      host.control.value = base.host ?? '';
      host.control.spellcheck = false;
      const port = this.field('Port', 'input', errorEls, 'port');
      port.control.value = base.port === undefined ? '' : String(base.port);
      port.control.inputMode = 'numeric';
      const hostPort = this.pair('connection-dialog-pair-port', host.row, port.row);

      const database = this.field('Database', 'input');
      database.control.value = base.database ?? '';
      database.control.spellcheck = false;
      const user = this.field('User', 'input', errorEls, 'user');
      user.control.value = base.user ?? '';
      user.control.spellcheck = false;
      const dbUser = this.pair('', database.row, user.row);

      const auth = this.field('Sign in with', 'select', errorEls, 'auth');

      const password = this.field('Password', 'input');
      password.control.type = 'password';
      password.control.autocomplete = 'new-password';
      password.control.disabled = found;
      const savePassword = document.createElement('input');
      savePassword.type = 'checkbox';
      savePassword.checked = base.savePassword;
      const savePasswordRow = this.checkRow(savePassword, 'Save password', 'Keep the password in the credential store');
      const passwordGroup = document.createElement('div');
      passwordGroup.className = 'connection-dialog-group';
      passwordGroup.append(password.row, savePasswordRow);

      // Token command: an argument list run without a shell, one argument per line, so an
      // argument with spaces needs no quoting.
      const preset = this.field('Token command', 'select');
      const tokenArgs = document.createElement('textarea');
      tokenArgs.className = 'connection-dialog-args';
      tokenArgs.rows = 4;
      tokenArgs.spellcheck = false;
      tokenArgs.placeholder = 'One argument per line, the program first';
      tokenArgs.setAttribute('aria-label', 'Token command arguments');
      tokenArgs.value = (base.tokenCommand ?? []).join('\n');
      const tokenError = document.createElement('span');
      tokenError.className = 'connection-dialog-error';
      errorEls.tokenCommand = tokenError;
      const presetNote = note();
      const placeholderNote = note('connection-dialog-warning');
      const tokenGroup = document.createElement('div');
      tokenGroup.className = 'connection-dialog-group';
      tokenGroup.append(preset.row, tokenArgs, tokenError, presetNote, placeholderNote);

      // TLS.
      const tlsMode = this.field('TLS', 'select');
      for (const m of Object.keys(TLS_LABELS) as TlsMode[]) tlsMode.control.append(option(m, TLS_LABELS[m]));
      tlsMode.control.value = base.tls.mode;
      const caFile = this.field('CA file', 'input');
      caFile.control.value = base.tls.caFile ?? '';
      caFile.control.placeholder = 'Optional PEM bundle trusted besides the system store';
      caFile.control.spellcheck = false;
      caFile.control.classList.add('command-pin-command');
      const caBrowse = this.browseButton(caFile.row);
      const trust = document.createElement('input');
      trust.type = 'checkbox';
      trust.checked = base.tls.trustServerCertificate;
      const trustRow = this.checkRow(trust, 'Trust server certificate', 'Encrypt without checking the certificate');
      // A quiet note until the box is checked, then a warning.
      const trustWarning = note();
      trustWarning.textContent =
        'Skips checking the certificate: the connection is encrypted, but anyone in between can pose as the server. Use it only for a local or test server.';
      const tlsGroup = document.createElement('div');
      tlsGroup.className = 'connection-dialog-group';
      tlsGroup.append(tlsMode.row, caFile.row, trustRow, trustWarning);

      // Every engine.
      const readOnly = document.createElement('input');
      readOnly.type = 'checkbox';
      readOnly.checked = base.readOnly;
      const readOnlyRow = this.checkRow(readOnly, 'Read only', '');
      const readOnlyNote = note();

      const agentAccess = document.createElement('input');
      agentAccess.type = 'checkbox';
      agentAccess.checked = base.agentAccess === true;
      const agentRow = this.checkRow(agentAccess, 'Allow agents to query (bb db query)', '');
      const agentWarning = note('connection-dialog-warning');
      agentWarning.textContent =
        'Agents in any pane can then read this database through bb db query. Writes are blocked only where the engine enforces read only.';

      const tag = this.field('Tag', 'select');
      for (const t of TAGS) tag.control.append(option(t, t === 'none' ? 'None' : t));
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
      const tagColor = this.pair('', tag.row, colorRow);

      const mysqlNote = note('connection-dialog-warning');
      mysqlNote.textContent = 'MySQL is not supported yet: this connection can be edited and saved, but not opened.';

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

      // Only a saved connection opened for editing can be removed; an update from a proposal is
      // about the draft, not the record.
      const removable = editing && original !== null && !proposal.existing ? original : null;
      const removeButton = removable ? document.createElement('button') : null;
      if (removeButton && removable) {
        removeButton.type = 'button';
        removeButton.textContent = 'Remove';
        removeButton.className = 'connection-dialog-remove';
        removeButton.title = 'Delete this saved connection, its saved password, and its query history';
        removeButton.addEventListener('click', () => {
          void (async () => {
            const ok = await new ConfirmDialog().open({
              title: `Remove ${removable.name || 'this connection'}?`,
              body: ['Its saved password and its query history are deleted with it. This cannot be undone.'],
              confirmLabel: 'Remove',
            });
            if (!ok || this.backdrop !== backdrop) return;
            removeButton.disabled = true;
            this.report(status, 'Removing...', false);
            try {
              // A running Test saves the draft; removing first would let that save bring it back.
              await this.testing;
              await store.remove(removable.id);
              password.control.value = '';
              this.finish(null);
            } catch (e) {
              this.report(status, `Could not remove: ${message(e)}`, true);
              removeButton.disabled = false;
            }
          })();
        });
      }

      const save = document.createElement('button');
      save.type = 'submit';
      save.className = 'hook-dialog-install';
      save.textContent = 'Save';

      const isServer = (): boolean => engine !== 'sqlite';

      const tokenList = (): string[] =>
        tokenArgs.value
          .split(/\r?\n/)
          .map((a) => a.trim())
          .filter((a) => a !== '');

      const parsedPort = (): number | undefined => {
        const raw = port.control.value.trim();
        // NaN reaches validateConnection, which names the field.
        return raw === '' ? undefined : Number(raw);
      };

      const draft = (): Connection => {
        const conn: Connection = {
          id: base.id,
          name: name.control.value.trim(),
          engine,
          auth: 'none',
          savePassword: false,
          tls: { ...base.tls },
          readOnly: readOnly.checked,
          tag: tag.control.value as Tag,
        };
        if (!isServer()) {
          conn.path = file.control.value.trim();
        } else {
          conn.auth = auth.control.value as Auth;
          const h = host.control.value.trim();
          if (h) conn.host = h;
          const p = parsedPort();
          if (p !== undefined) conn.port = p;
          const d = database.control.value.trim();
          if (d) conn.database = d;
          const u = user.control.value.trim();
          if (u && conn.auth !== 'integrated') conn.user = u;
          conn.savePassword = conn.auth === 'password' && savePassword.checked;
          if (conn.auth === 'tokenCommand') {
            const args = tokenList();
            if (args.length) conn.tokenCommand = args;
          }
          conn.tls = { mode: tlsMode.control.value as TlsMode, trustServerCertificate: trust.checked };
          const ca = caFile.control.value.trim();
          if (ca) conn.tls.caFile = ca;
        }
        if (agentAccess.checked) conn.agentAccess = true;
        if (color !== undefined) conn.color = color;
        return conn;
      };

      const showErrors = (errors: ConnectionErrors): void => {
        for (const f of FIELD_ORDER) {
          const el = errorEls[f];
          if (!el) continue;
          el.textContent = errors[f] ?? '';
          el.hidden = !errors[f];
        }
      };

      /** The record's errors; shown once Save or Test has been tried, then kept current. */
      const check = (): ConnectionErrors => {
        const errors = validateConnection(draft());
        if (attempted) showErrors(errors);
        return errors;
      };

      const firstError = (errors: ConnectionErrors): ConnectionField | undefined =>
        FIELD_ORDER.find((f) => errors[f] !== undefined);

      const focusField = (f: ConnectionField): void => {
        const control: Record<ConnectionField, HTMLElement> = {
          name: name.control,
          path: file.control,
          host: host.control,
          port: port.control,
          user: user.control,
          auth: auth.control,
          tokenCommand: tokenArgs,
        };
        control[f].focus();
      };

      const fillAuth = (keep: Auth): void => {
        const choices = authOptions(engine);
        // Keep a record's own auth listed (Windows authentication opened on macOS) so opening
        // it changes nothing; validation says why it cannot be saved as is.
        auth.control.replaceChildren();
        for (const a of choices) auth.control.append(option(a, AUTH_LABELS[a]));
        if (!choices.includes(keep) && keep === base.auth && base.engine === engine && engine !== 'sqlite') {
          auth.control.append(option(keep, `${AUTH_LABELS[keep]} (not available here)`));
        }
        const values = Array.from(auth.control.options, (o) => o.value);
        auth.control.value = values.includes(keep) ? keep : choices[0];
      };

      const fillPresets = (): void => {
        preset.control.replaceChildren(option('', 'Fill from a preset...'));
        for (const p of presetsForEngine(engine)) preset.control.append(option(p.id, p.label));
        preset.control.value = '';
        presetNote.textContent = '';
      };

      const syncPlaceholders = (): void => {
        const args = tokenList();
        placeholderNote.textContent = hasPlaceholder(args)
          ? `Replace ${args.filter((a) => /^<[a-z]+>$/.test(a)).join(', ')} before connecting.`
          : '';
        placeholderNote.hidden = placeholderNote.textContent === '';
      };

      const syncPasswordHint = (): void => {
        if (found) {
          password.control.placeholder = 'Password found in config';
          return;
        }
        password.control.placeholder = savePassword.checked
          ? hadSavedPassword
            ? 'Saved; type a new one to replace it'
            : 'Stored in the credential store on Save'
          : 'Used by Test only; asked for on connect';
      };

      /** Shows the fields the engine and auth use; the hidden ones keep their values. */
      const syncVisibility = (): void => {
        const server = isServer();
        const a = auth.control.value as Auth;
        file.row.hidden = server;
        for (const el of [hostPort, dbUser, auth.row, tlsGroup]) el.hidden = !server;
        passwordGroup.hidden = !server || a !== 'password';
        tokenGroup.hidden = !server || a !== 'tokenCommand';
        caFile.row.hidden = tlsMode.control.value !== 'verify';
        trustWarning.classList.toggle('connection-dialog-warning', trust.checked);
        user.control.disabled = a === 'integrated';
        user.control.placeholder =
          a === 'integrated'
            ? 'Your Windows account'
            : a === 'tokenCommand' && engine === 'sqlserver'
              ? 'Optional; the token names the user'
              : '';
        port.control.placeholder = String(defaultPort(engine) ?? '');
        readOnlyNote.textContent = READ_ONLY_NOTES[engine];
        readOnlyNote.hidden = readOnlyNote.textContent === '';
        agentWarning.hidden = !agentAccess.checked;
        mysqlNote.hidden = engine !== 'mysql';
        test.disabled = engine === 'mysql';
        syncPasswordHint();
        syncPlaceholders();
      };

      const changed = (): void => {
        syncVisibility();
        check();
      };

      engineField.control.addEventListener('change', () => {
        const previous = engine;
        engine = engineField.control.value as Engine;
        const raw = port.control.value.trim();
        const oldDefault = defaultPort(previous);
        if (raw === '' || (oldDefault !== undefined && raw === String(oldDefault))) {
          const p = defaultPort(engine);
          port.control.value = p === undefined ? '' : String(p);
        }
        // A SQLite record's auth and TLS mean nothing, so leaving SQLite starts from a password
        // and the host's default TLS mode.
        if (previous === 'sqlite') tlsMode.control.value = defaultTlsMode(host.control.value.trim());
        fillAuth(previous === 'sqlite' ? 'password' : (auth.control.value as Auth));
        fillPresets();
        changed();
      });
      auth.control.addEventListener('change', changed);
      host.control.addEventListener('input', () => {
        if (!tlsTouched) tlsMode.control.value = defaultTlsMode(host.control.value.trim());
        changed();
      });
      tlsMode.control.addEventListener('change', () => {
        tlsTouched = true;
        changed();
      });
      for (const el of [name.control, file.control, port.control, user.control, database.control, tokenArgs]) {
        el.addEventListener('input', changed);
      }
      for (const el of [savePassword, trust, agentAccess]) el.addEventListener('change', changed);

      preset.control.addEventListener('change', () => {
        const p = presetById(preset.control.value);
        if (!p) {
          presetNote.textContent = '';
          return;
        }
        tokenArgs.value = p.args(draft()).join('\n');
        presetNote.textContent = p.note ?? '';
        changed();
      });

      browse.addEventListener('click', () => {
        this.pick(browse, status, file.control, false, (picked) => {
          if (name.control.value.trim() === '') name.control.value = fileName(picked);
          changed();
        });
      });
      caBrowse.addEventListener('click', () => {
        this.pick(caBrowse, status, caFile.control, true, changed);
      });

      /** Validates for Save or Test; false (with the errors shown) when the record is not ready. */
      const ready = (): boolean => {
        attempted = true;
        const errors = check();
        const first = firstError(errors);
        if (first === undefined) return true;
        this.report(status, 'Fix the fields marked above.', true);
        focusField(first);
        return false;
      };

      test.addEventListener('click', () => {
        if (!ready()) return;
        const args = tokenList();
        if (auth.control.value === 'tokenCommand' && isServer() && hasPlaceholder(args)) {
          this.report(status, 'Replace the placeholders in the token command first.', true);
          tokenArgs.focus();
          return;
        }
        const conn = draft();
        const typed =
          !found && conn.auth === 'password' && password.control.value !== '' ? password.control.value : null;
        test.disabled = true;
        save.disabled = true;
        this.report(status, 'Testing...', false);
        const run = (async (): Promise<void> => {
          const paneId = `conn-test-${Math.random().toString(36).slice(2, 10)}`;
          try {
            wroteDraft = true;
            await store.upsert(conn);
            // Attached under the id Save will use, so the core connects with the found password.
            if (found && proposal.proposalId) await dbProposalAttach(proposal.proposalId, conn.id);
            const info = await dbConnect(paneId, conn.id, typed);
            this.report(status, `Connected. Server version ${info.serverVersion}.`, false);
          } catch (e) {
            this.report(status, testError(e), true);
          } finally {
            await dbDisconnect(paneId).catch(() => {});
          }
        })();
        this.testing = run;
        void run.then(() => {
          if (this.backdrop !== backdrop) return;
          save.disabled = false;
          syncVisibility();
        });
      });

      /** Puts back what a Test saved, as Cancel promises. */
      const undoDraft = (): void => {
        if (!wroteDraft) return;
        void this.testing
          .then(() => (original ? store.upsert(original) : store.remove(base.id)))
          .catch((e: unknown) => console.warn('restoring the connection after Cancel failed:', e));
      };

      const cancelDialog = (): void => {
        password.control.value = '';
        if (connString) connString.control.value = '';
        this.finish(null);
        undoDraft();
      };

      const fill = (): void => {
        if (!connString || !fillButton || !fromString) return;
        const text = connString.control.value.trim();
        if (!text) {
          this.report(status, 'Paste a connection string first.', true);
          connString.control.focus();
          return;
        }
        fillButton.disabled = true;
        this.report(status, 'Reading the connection string...', false);
        // The hint only settles a keyword string both drivers read; the proposal's dialog then
        // says the engine was guessed. SQL Server is the likelier owner of such a string.
        const hint = engine === 'postgres' ? 'postgres' : 'sqlserver';
        let handedOff = false;
        fromString(text, hint, () => {
          handedOff = true;
          password.control.value = '';
          connString.control.value = '';
          // Close without resolving: the proposal's dialog decides what this one resolves to.
          this.settle = null;
          this.finish(null);
          undoDraft();
        })
          .then((saved) => resolve(saved))
          .catch((e: unknown) => {
            if (handedOff) {
              console.warn('showing the connection from the string failed:', e);
              resolve(null);
              return;
            }
            if (this.backdrop !== backdrop) return;
            this.report(status, message(e), true);
            fillButton.disabled = false;
          });
      };
      fillButton?.addEventListener('click', fill);
      connString?.control.addEventListener('keydown', (e) => {
        if (e.key !== 'Enter') return;
        // Enter here fills in; it must not reach the form as a Save.
        e.preventDefault();
        fill();
      });

      const buttons = document.createElement('div');
      buttons.className = 'hook-dialog-buttons';
      if (removeButton) buttons.append(removeButton);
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
        if (save.disabled || !ready()) return;
        const conn = draft();
        const typed = found ? '' : password.control.value;
        save.disabled = true;
        this.report(status, 'Saving...', false);
        // Wait out a running Test so its save does not land after this one.
        void this.testing
          .then(async () => {
            await store.upsert(conn);
            wroteDraft = true;
            if (conn.auth === 'password' && conn.savePassword) {
              if (typed !== '' && !(await this.storePassword(conn.id, typed))) {
                this.report(status, 'The connection was saved, but not its password.', true);
                save.disabled = false;
                return;
              }
            } else if (hadSavedPassword) {
              // The stored password would otherwise outlive the choice not to keep one.
              await dbClearPassword(conn.id).catch((err: unknown) =>
                console.warn('clearing the saved password failed:', err),
              );
            }
            password.control.value = '';
            this.finish(conn);
          })
          .catch((err: unknown) => {
            this.report(status, `Could not save: ${message(err)}`, true);
            save.disabled = false;
          });
      });

      if (connString) fields.append(connString.row);
      fields.append(
        engineField.row,
        name.row,
        file.row,
        hostPort,
        dbUser,
        auth.row,
        passwordGroup,
        tokenGroup,
        tlsGroup,
        readOnlyRow,
        readOnlyNote,
        agentRow,
        agentWarning,
        tagColor,
        mysqlNote,
      );
      box.append(title, ...intro, fields, status, buttons);
      fillAuth(base.auth);
      fillPresets();
      syncVisibility();
      showErrors({});
      backdrop.append(box);
      document.body.append(backdrop);
      this.backdrop = backdrop;

      const empty = (el: HTMLInputElement): boolean => el.value.trim() === '';
      const focus = empty(name.control)
        ? name.control
        : !isServer() && empty(file.control)
          ? file.control
          : isServer() && empty(host.control)
            ? host.control
            : isServer() && auth.control.value === 'password' && savePassword.checked && !hadSavedPassword
              ? password.control
              : name.control;
      focus.focus();
    });
  }

  /**
   * Stores a password; false when it was not stored (the user declined file storage on Linux, or
   * the store failed, reported by the caller). The core asks for file permission only while
   * `linux.allowFileCredentials` is off, so the confirm shows once, as for forge tokens.
   */
  private async storePassword(connectionId: string, password: string): Promise<boolean> {
    try {
      await dbSetPassword(connectionId, password);
      return true;
    } catch (err) {
      if (message(err) !== NEEDS_FILE_PERMISSION) throw err;
      if (!(await askFileCredentials())) return false;
      // The setting reaches the core on the file watcher's schedule, so the retry says it too.
      await dbSetPassword(connectionId, password, true);
      return true;
    }
  }

  private pick(
    button: HTMLButtonElement,
    status: HTMLElement,
    input: HTMLInputElement,
    any: boolean,
    after: (picked: string) => void,
  ): void {
    button.disabled = true;
    dbPickFile(input.value.trim() || null, any)
      .then((picked) => {
        if (picked === null) return;
        input.value = picked;
        after(picked);
      })
      .catch((e: unknown) => this.report(status, `Could not open the file picker: ${message(e)}`, true))
      .finally(() => {
        button.disabled = false;
      });
  }

  private field<K extends 'input' | 'select'>(
    label: string,
    tagName: K,
    errors?: Partial<Record<ConnectionField, HTMLElement>>,
    key?: ConnectionField,
  ): Field<K extends 'input' ? HTMLInputElement : HTMLSelectElement> {
    const row = document.createElement('label');
    row.className = 'command-pin-field';
    const text = document.createElement('span');
    text.textContent = label;
    const control = document.createElement(tagName) as K extends 'input' ? HTMLInputElement : HTMLSelectElement;
    if (control instanceof HTMLInputElement) control.type = 'text';
    row.append(text, control);
    if (errors && key) {
      const error = document.createElement('span');
      error.className = 'connection-dialog-error';
      row.append(error);
      errors[key] = error;
    }
    return { row, control };
  }

  /** A Browse button laid over the right end of a path field's input. */
  private browseButton(row: HTMLElement): HTMLButtonElement {
    return this.overlayButton(row, 'Browse');
  }

  /** A button laid over the right end of a field's input. */
  private overlayButton(row: HTMLElement, label: string): HTMLButtonElement {
    const button = document.createElement('button');
    button.type = 'button';
    button.textContent = label;
    const input = row.querySelector('input');
    const wrap = document.createElement('span');
    wrap.className = 'connection-dialog-file';
    input?.replaceWith(wrap);
    if (input) wrap.append(input);
    wrap.append(button);
    return button;
  }

  private pair(extraClass: string, a: HTMLElement, b: HTMLElement): HTMLElement {
    const div = document.createElement('div');
    div.className = `connection-dialog-pair ${extraClass}`.trim();
    div.append(a, b);
    return div;
  }

  private checkRow(input: HTMLInputElement, label: string, tip: string): HTMLElement {
    const row = document.createElement('label');
    row.className = 'connection-dialog-check';
    if (tip) row.title = tip;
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

/** Test's report for a failed connect, in the dialog's words for the two password rejections. */
function testError(e: unknown): string {
  if (message(e).trim() === NEEDS_PASSWORD) return 'Enter the password to test.';
  const detail = authFailedDetail(e);
  if (detail !== null) return detail ? `The server refused the password: ${detail}` : 'The server refused the password.';
  return message(e);
}
