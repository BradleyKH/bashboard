import { describe, expect, it } from 'vitest';
import type { HistoryEntry } from './databaseApi';
import { filterHistory, outcomeLabel, summaryLine, whenLabel } from './queryHistoryModel';

function entry(over: Partial<HistoryEntry> = {}): HistoryEntry {
  return {
    at: 0,
    source: 'pane',
    sql: 'select 1',
    database: null,
    rows: null,
    error: null,
    elapsedMs: null,
    cancelled: false,
    ...over,
  };
}

describe('filterHistory', () => {
  const entries = [entry({ sql: 'SELECT * FROM Users' }), entry({ sql: 'update orders set x = 1' })];

  it('matches a substring of the SQL regardless of case', () => {
    expect(filterHistory(entries, 'users')).toEqual([entries[0]]);
    expect(filterHistory(entries, 'ORDERS')).toEqual([entries[1]]);
  });

  it('keeps everything for blank text and nothing for no match', () => {
    expect(filterHistory(entries, '  ')).toEqual(entries);
    expect(filterHistory(entries, 'zzz')).toEqual([]);
  });
});

describe('summaryLine', () => {
  it('returns a single line as is', () => {
    expect(summaryLine('select 1')).toBe('select 1');
  });

  it('collapses whitespace and skips leading blank lines', () => {
    expect(summaryLine('\n  \n  select   a,\tb  from t')).toBe('select a, b from t');
  });

  it('adds an ellipsis when more lines follow', () => {
    expect(summaryLine('select a\r\nfrom t\nwhere x')).toBe('select a …');
  });

  it('ignores trailing blank lines', () => {
    expect(summaryLine('select a\n\n  \n')).toBe('select a');
  });

  it('is empty for blank text', () => {
    expect(summaryLine('  \n ')).toBe('');
  });
});

describe('whenLabel', () => {
  const now = new Date(2026, 11, 2, 15, 0, 0).getTime();
  const ago = (ms: number): number => now - ms;
  const min = 60_000;
  const hour = 60 * min;

  it('reads just now under a minute, and for a clock a little ahead', () => {
    expect(whenLabel(ago(30_000), now)).toBe('just now');
    expect(whenLabel(now + 5000, now)).toBe('just now');
  });

  it('counts minutes and hours', () => {
    expect(whenLabel(ago(5 * min), now)).toBe('5 min ago');
    expect(whenLabel(ago(59 * min), now)).toBe('59 min ago');
    expect(whenLabel(ago(3 * hour + 10 * min), now)).toBe('3 h ago');
  });

  it('says yesterday by calendar day', () => {
    expect(whenLabel(new Date(2026, 11, 1, 10, 0).getTime(), now)).toBe('yesterday');
    expect(whenLabel(new Date(2026, 11, 1, 1, 0).getTime(), now)).toBe('yesterday');
  });

  it('falls back to a short date, with the year when it differs', () => {
    const sameYear = new Date(2026, 10, 20, 12, 0);
    expect(whenLabel(sameYear.getTime(), now)).toBe(sameYear.toLocaleDateString(undefined, { month: 'short', day: 'numeric' }));
    const older = new Date(2025, 5, 3, 12, 0);
    expect(whenLabel(older.getTime(), now)).toBe(
      older.toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' }),
    );
  });
});

describe('outcomeLabel', () => {
  it('counts rows', () => {
    expect(outcomeLabel(entry({ rows: 12 }))).toBe('12 rows');
    expect(outcomeLabel(entry({ rows: 1 }))).toBe('1 row');
    expect(outcomeLabel(entry({ rows: 0 }))).toBe('0 rows');
  });

  it('says done when there was no result set', () => {
    expect(outcomeLabel(entry())).toBe('done');
  });

  it('says error or cancelled, cancelled first', () => {
    expect(outcomeLabel(entry({ error: 'boom' }))).toBe('error');
    expect(outcomeLabel(entry({ cancelled: true }))).toBe('cancelled');
    expect(outcomeLabel(entry({ cancelled: true, error: 'canceling statement' }))).toBe('cancelled');
  });
});
