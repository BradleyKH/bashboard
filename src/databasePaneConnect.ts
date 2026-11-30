// Connecting a Database pane with the password prompt (docs/design/database.md section 4.33):
// the core says when it needs a password (`bashboard:needs-password`) or refused one
// (`bashboard:auth-failed: ...`), and the page asks, then tries again with the typed one.

import { ConfirmDialog } from './confirmDialog';
import type { Connection } from './connectionsModel';
import { connectionsStore } from './connectionsStore';
import { dbConnect, dbSetPassword, isPasswordError, NEEDS_FILE_PERMISSION, type SessionInfo } from './databaseApi';
import { passwordPromptError } from './databasePaneModel';
import { PasswordPrompt } from './passwordPrompt';
import { saveSetting } from './settings';
import { showToast } from './toast';

export interface ConnectRequest {
  paneId: string;
  conn: Connection;
  /** Overrides the connection's database for this session. */
  database: string | null;
  /** False for a restored pane's quiet connect: a missing password leaves it unconnected instead of asking. */
  prompt: boolean;
  /** False once the pane moved on (another connect, a disconnect, or closing), so no prompt opens for it. */
  isCurrent: () => boolean;
}

/** Thrown out of `connectWithPrompt` when the user dismissed the prompt or a quiet connect needed it. */
export class PasswordDeclined extends Error {}

function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/**
 * Connects, asking for the password as often as the server refuses it. A typed password goes
 * only to the core (which remembers it until the app quits); with Save checked it is stored once
 * the server has accepted it, so a wrong one is never saved.
 */
export async function connectWithPrompt(req: ConnectRequest): Promise<SessionInfo> {
  const prompt = new PasswordPrompt();
  let password: string | null = null;
  let save = false;
  for (;;) {
    try {
      const info = await dbConnect(req.paneId, req.conn.id, password, req.database);
      if (save && password !== null) void savePassword(req.conn.id, password);
      return info;
    } catch (e) {
      if (!isPasswordError(e) || !req.isCurrent()) throw e;
      if (!req.prompt) throw new PasswordDeclined(errorText(e));
      const answer = await prompt.open(req.conn, passwordPromptError(e));
      if (!answer) throw new PasswordDeclined('No password given');
      if (!req.isCurrent()) throw new PasswordDeclined('Superseded');
      password = answer.password;
      save = answer.save;
    }
  }
}

/** Stores the password and marks the record so later connects skip the prompt; failures toast. */
async function savePassword(connectionId: string, password: string): Promise<void> {
  try {
    if (!(await storePassword(connectionId, password))) return;
    const current = connectionsStore.get(connectionId);
    if (current && !current.savePassword) await connectionsStore.upsert({ ...current, savePassword: true });
  } catch (e) {
    showToast(`Could not save the password: ${errorText(e)}`);
  }
}

/**
 * False when the user declined file storage on Linux. The core asks for file permission only
 * while `linux.allowFileCredentials` is off, so the confirm shows once, as for forge tokens.
 */
async function storePassword(connectionId: string, password: string): Promise<boolean> {
  try {
    await dbSetPassword(connectionId, password);
    return true;
  } catch (err) {
    if (errorText(err) !== NEEDS_FILE_PERMISSION) throw err;
    const ok = await new ConfirmDialog().open({
      title: 'Store the password in a file?',
      body: [
        "No keyring is running, so the password can only be kept in a file that only you can read, in Bashboard's config folder.",
      ],
      confirmLabel: 'Allow',
    });
    if (!ok) return false;
    await saveSetting(['linux', 'allowFileCredentials'], true);
    // The setting reaches the core on the file watcher's schedule, so the retry says it too.
    await dbSetPassword(connectionId, password, true);
    return true;
  }
}
