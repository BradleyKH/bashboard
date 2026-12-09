import { describe, expect, it } from 'vitest';
import { asRange, clampRange, rangeError } from './lineRange';

describe('asRange', () => {
  it('makes a single line a span of one', () => {
    expect(asRange(7)).toEqual({ start: 7, end: 7 });
  });
  it('passes a span and null through', () => {
    expect(asRange({ start: 2, end: 5 })).toEqual({ start: 2, end: 5 });
    expect(asRange(null)).toBeNull();
  });
});

describe('rangeError', () => {
  it('accepts a span and a single line', () => {
    expect(rangeError({ start: 3, end: 9 })).toBeNull();
    expect(rangeError({ start: 4, end: 4 })).toBeNull();
  });
  it('rejects an end before the start', () => {
    expect(rangeError({ start: 9, end: 3 })).not.toBeNull();
  });
  it('rejects lines below 1 and fractions', () => {
    expect(rangeError({ start: 0, end: 3 })).not.toBeNull();
    expect(rangeError({ start: 1.5, end: 3 })).not.toBeNull();
  });
});

describe('clampRange', () => {
  it('leaves a span inside the document alone', () => {
    expect(clampRange({ start: 2, end: 4 }, 10)).toEqual({ start: 2, end: 4 });
  });
  it('clamps an end past the last line', () => {
    expect(clampRange({ start: 8, end: 99 }, 10)).toEqual({ start: 8, end: 10 });
  });
  it('shows the last line for a span wholly past the end', () => {
    expect(clampRange({ start: 50, end: 60 }, 10)).toEqual({ start: 10, end: 10 });
  });
  it('handles an empty document', () => {
    expect(clampRange({ start: 3, end: 5 }, 0)).toEqual({ start: 1, end: 1 });
  });
});
