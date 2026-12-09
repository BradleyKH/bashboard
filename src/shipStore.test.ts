import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ForgeRepo, PullList, PullRequest } from './forgeApi';

const api = vi.hoisted(() => ({
  forgeRepo: vi.fn(),
  forgePulls: vi.fn(),
  forgePullChecks: vi.fn(),
  forgeRuns: vi.fn(),
  onForgeAuthChanged: vi.fn(),
}));

vi.mock('./forgeApi', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./forgeApi')>()),
  forgeRepo: api.forgeRepo,
  forgePulls: api.forgePulls,
  forgePullChecks: api.forgePullChecks,
  forgeRuns: api.forgeRuns,
  onForgeAuthChanged: api.onForgeAuthChanged,
}));

const { ShipStore } = await import('./shipStore');

const REPO = { host: 'github.com', owner: 'acme', name: 'api', branch: 'main', capabilities: {} } as ForgeRepo;

function pull(number: number, state: PullRequest['state'] = 'open'): PullRequest {
  return { id: `id${number}`, number, state, checksPending: false } as PullRequest;
}

function list(...items: PullRequest[]): PullList {
  return { items, total: items.length };
}

describe('ShipStore.waitForPulls', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.stubGlobal('document', { addEventListener: vi.fn(), removeEventListener: vi.fn(), visibilityState: 'visible' });
    api.onForgeAuthChanged.mockResolvedValue(() => {});
    api.forgeRepo.mockResolvedValue(REPO);
    api.forgeRuns.mockResolvedValue([]);
    api.forgePullChecks.mockResolvedValue([]);
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  it('resolves ready once the list loads, and again after a filter change reloads it', async () => {
    api.forgePulls.mockImplementation(async (_root: string, openOnly: boolean) =>
      openOnly ? list(pull(1)) : list(pull(1), pull(2, 'merged')),
    );
    const store = ShipStore.for('/repo/ready');
    store.setWanted('a', true, 'pulls');
    expect(await store.waitForPulls(1000)).toBe('ready');
    expect(store.pulls.map((p) => p.number)).toEqual([1]);

    await store.setPullsOpenOnly(false);
    expect(await store.waitForPulls(1000)).toBe('ready');
    expect(store.pulls.map((p) => p.number)).toEqual([1, 2]);
    store.release();
  });

  it('reports a failure that arrives after the call, not one already on record', async () => {
    api.forgePulls.mockRejectedValue({ kind: 'network', message: 'offline', url: null, command: null });
    const store = ShipStore.for('/repo/error');
    store.setWanted('a', true, 'pulls');
    expect(await store.waitForPulls(1000)).toBe('error');
    expect(store.errorFor('pulls')?.kind).toBe('network');
    store.release();
  });

  it('times out when nothing answers', async () => {
    api.forgePulls.mockReturnValue(new Promise(() => {}));
    const store = ShipStore.for('/repo/slow');
    store.setWanted('a', true, 'pulls');
    const waiting = store.waitForPulls(500);
    await vi.advanceTimersByTimeAsync(500);
    expect(await waiting).toBe('timeout');
    store.release();
  });
});
