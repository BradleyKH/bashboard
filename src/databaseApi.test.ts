import { describe, expect, it } from 'vitest';
import { AUTH_FAILED_PREFIX, NEEDS_PASSWORD, authFailedDetail, isPasswordError } from './databaseApi';

describe('isPasswordError', () => {
  it('recognizes the needs-password rejection as a string or an Error', () => {
    expect(isPasswordError(NEEDS_PASSWORD)).toBe(true);
    expect(isPasswordError(new Error(NEEDS_PASSWORD))).toBe(true);
  });

  it('recognizes an auth failure with or without the server message', () => {
    expect(isPasswordError(`${AUTH_FAILED_PREFIX}: password authentication failed for user "app"`)).toBe(true);
    expect(isPasswordError(AUTH_FAILED_PREFIX)).toBe(true);
  });

  it('leaves every other failure alone', () => {
    expect(isPasswordError('connection refused')).toBe(false);
    expect(isPasswordError(undefined)).toBe(false);
    expect(isPasswordError('the bashboard:needs-password text appears inside another error')).toBe(false);
  });
});

describe('authFailedDetail', () => {
  it('returns the server message after the prefix', () => {
    expect(authFailedDetail(`${AUTH_FAILED_PREFIX}: Login failed for user 'sa'`)).toBe("Login failed for user 'sa'");
    expect(authFailedDetail(AUTH_FAILED_PREFIX)).toBe('');
  });

  it('is null for any other error', () => {
    expect(authFailedDetail(NEEDS_PASSWORD)).toBeNull();
    expect(authFailedDetail('boom')).toBeNull();
  });
});
