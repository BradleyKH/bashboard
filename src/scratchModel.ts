/** Scratch pad text rules (docs/design/files.md section 4.15). */

import { item, type MenuItem } from './contextMenuModel';

/** Half a second after typing stops, the pad's text is saved. */
export const SCRATCH_SAVE_DELAY_MS = 500;

const TITLE_MAX = 32;
const FALLBACK_TITLE = 'Scratch';

/**
 * The first non-empty line, trimmed and shortened to 32 characters (the ellipsis counts toward
 * the 32), or "Scratch" when the pad has no text.
 */
export function scratchTitle(text: string): string {
  const line = text
    .split(/\r?\n/)
    .map((l) => l.trim())
    .find((l) => l.length > 0);
  if (line === undefined) return FALLBACK_TITLE;
  if (line.length <= TITLE_MAX) return line;
  return `${line.slice(0, TITLE_MAX - 3)}...`;
}

/** A pad is empty when its text is blank; empty pads are not kept in layouts or confirmed on close. */
export function isScratchEmpty(text: string): boolean {
  return text.trim().length === 0;
}

/**
 * The text to add after a pad's existing text so that `text` starts after one blank line. Only the
 * tail is returned, so the pad's own text is never rewritten and the caret can stay where it is.
 * A pad with no text takes `text` as it is.
 */
export function scratchAppendText(existing: string, text: string): string {
  if (text.length === 0) return '';
  if (isScratchEmpty(existing)) return text;
  // The textarea's value always uses LF, so only the trailing newlines of the pad matter here.
  if (existing.endsWith('\n\n')) return text;
  if (existing.endsWith('\n')) return `\n${text}`;
  return `\n\n${text}`;
}

export function newScratchId(): string {
  return crypto.randomUUID();
}

export interface ScratchMenuHandlers {
  send: () => void;
  copyAll: () => void;
  clear: () => void;
  saveAs: () => void;
}

/** The pad's own items, added after the text field menu's (docs/design/terminal.md section 4.4). */
export function scratchMenuExtras(state: { canSend: boolean }, handlers: ScratchMenuHandlers): MenuItem[] {
  return [
    item('Send', handlers.send, { enabled: state.canSend }),
    item('Copy all', handlers.copyAll),
    item('Clear', handlers.clear),
    item('Save as', handlers.saveAs),
  ];
}
