import { beforeEach, describe, expect, it, vi } from 'vitest';

const invoke = vi.fn();
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {
    onmessage: (msg: unknown) => void = () => undefined;
  },
}));

import { AUTH_FAILED_PREFIX, NEEDS_PASSWORD, authFailedDetail, dbExportAll, isPasswordError } from './databaseApi';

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

describe('dbExportAll', () => {
  beforeEach(() => invoke.mockReset());

  it('invokes db_export_all with the run, result, format, table, and a progress channel', async () => {
    invoke.mockResolvedValue({ path: 'C:/out.csv', rows: 5, cancelled: false });
    const seen: number[] = [];
    const out = await dbExportAll('run-1', 2, 'csv', 'public.users', (n) => seen.push(n));
    expect(out).toEqual({ path: 'C:/out.csv', rows: 5, cancelled: false });
    const [cmd, args] = invoke.mock.calls[0] as [string, Record<string, unknown>];
    expect(cmd).toBe('db_export_all');
    expect(args).toMatchObject({ runId: 'run-1', resultIndex: 2, format: 'csv', table: 'public.users' });
    (args.onProgress as { onmessage: (m: { rows: number }) => void }).onmessage({ rows: 250 });
    expect(seen).toEqual([250]);
  });

  it('sends a null table when none is given', async () => {
    invoke.mockResolvedValue({ path: null, rows: 0, cancelled: false });
    await dbExportAll('run-1', 0, 'json', undefined, () => undefined);
    expect((invoke.mock.calls[0] as [string, Record<string, unknown>])[1].table).toBeNull();
  });
});
