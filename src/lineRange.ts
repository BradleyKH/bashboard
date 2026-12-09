/** A 1-based, inclusive span of lines a preview marks (docs/design/files.md section 4.12). */
export interface LineRange {
  start: number;
  end: number;
}

/** What a preview is asked to reveal: one line, a span, or nothing. */
export type LineTarget = number | LineRange | null;

/** The target as a span; a single line is a span of one. */
export function asRange(target: LineTarget): LineRange | null {
  if (target === null) return null;
  return typeof target === 'number' ? { start: target, end: target } : target;
}

/** An error message for a span that ends before it starts or has a non-positive line, else null. */
export function rangeError(range: LineRange): string | null {
  if (!Number.isInteger(range.start) || !Number.isInteger(range.end) || range.start < 1 || range.end < 1) {
    return 'line numbers start at 1';
  }
  if (range.end < range.start) return 'the range ends before it starts';
  return null;
}

/** The span clamped into a document of `lineCount` lines; a span past the end shows its last line. */
export function clampRange(range: LineRange, lineCount: number): LineRange {
  const last = Math.max(1, lineCount);
  const start = Math.min(Math.max(1, range.start), last);
  const end = Math.min(Math.max(start, range.end), last);
  return { start, end };
}
