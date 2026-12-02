// Pure helpers for the Database pane's query history list (docs/design/database.md section 4.33).

import type { HistoryEntry } from './databaseApi';

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;

/** Entries whose SQL contains `text`, case-insensitively; blank text keeps them all. */
export function filterHistory(entries: HistoryEntry[], text: string): HistoryEntry[] {
  const needle = text.trim().toLowerCase();
  if (!needle) return entries;
  return entries.filter((e) => e.sql.toLowerCase().includes(needle));
}

/** The first non-blank line with whitespace collapsed, and an ellipsis when more lines follow. */
export function summaryLine(sql: string): string {
  const lines = sql.split(/\r?\n/).filter((l) => l.trim() !== '');
  if (lines.length === 0) return '';
  const first = lines[0].replace(/\s+/g, ' ').trim();
  return lines.length > 1 ? `${first} …` : first;
}

function startOfDay(ms: number): number {
  const d = new Date(ms);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

/** "just now", "5 min ago", "3 h ago", "yesterday", then a short date (with the year when it differs). */
export function whenLabel(at: number, now: number): string {
  const age = now - at;
  if (age < MINUTE) return 'just now';
  if (age < HOUR) return `${Math.floor(age / MINUTE)} min ago`;
  if (age < 24 * HOUR) return `${Math.floor(age / HOUR)} h ago`;
  // Counted in calendar days, so 30 hours ago can be "yesterday" or two days back depending on the clock.
  const days = Math.round((startOfDay(now) - startOfDay(at)) / (24 * HOUR));
  if (days === 1) return 'yesterday';
  const then = new Date(at);
  const sameYear = then.getFullYear() === new Date(now).getFullYear();
  return then.toLocaleDateString(undefined, sameYear ? { month: 'short', day: 'numeric' } : { month: 'short', day: 'numeric', year: 'numeric' });
}

/** What a run came to: "12 rows", "1 row", "cancelled", "error", or "done" when it made no result set. */
export function outcomeLabel(entry: HistoryEntry): string {
  if (entry.cancelled) return 'cancelled';
  if (entry.error !== null) return 'error';
  if (entry.rows === null) return 'done';
  return `${entry.rows.toLocaleString()} ${entry.rows === 1 ? 'row' : 'rows'}`;
}
