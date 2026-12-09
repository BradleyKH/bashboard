// A pane's user-set name, which stands in for its automatic title wherever the pane's title
// shows: its title strip, its dashboard card, and a tab that follows it. Pure, no DOM.

export const PANE_NAME_MAX = 80;

/**
 * The name as stored: whitespace runs (newlines included, since a title is one line) collapsed
 * to one space, trimmed, and capped at `PANE_NAME_MAX` characters; null for an empty or non-string
 * value, which means no name.
 */
export function normalizePaneName(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  const flat = raw.replace(/\s+/g, ' ').trim();
  if (flat === '') return null;
  // Counted by code point, so the cap never splits a surrogate pair.
  const chars = Array.from(flat);
  return chars.length > PANE_NAME_MAX ? chars.slice(0, PANE_NAME_MAX).join('').trimEnd() : flat;
}

/** The title a pane shows: its name when set, else its automatic title. */
export function paneTitle(name: string | null | undefined, autoTitle: string): string {
  return name || autoTitle;
}

/**
 * The name an inline rename leaves, or undefined when it changes nothing. An empty value clears
 * the name. Saving the automatic title untouched keeps the pane unnamed, so its title goes on
 * following its session or folder rather than freezing at what it showed when the box opened.
 */
export function renamedPaneName(input: string, current: string | null, autoTitle: string): string | null | undefined {
  const next = normalizePaneName(input);
  if (next === current) return undefined;
  if (current === null && next === normalizePaneName(autoTitle)) return undefined;
  return next;
}
