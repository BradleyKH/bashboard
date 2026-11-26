import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ContainersSnapshot } from './containers';

const api = vi.hoisted(() => ({
  listContainers: vi.fn(),
  onContainersChanged: vi.fn(),
  watchContainers: vi.fn(),
}));

vi.mock('./containers', () => ({
  EMPTY_SNAPSHOT: { engines: [], containers: [] },
  listContainers: api.listContainers,
  onContainersChanged: api.onContainersChanged,
  watchContainers: api.watchContainers,
}));

const { ContainersStore } = await import('./containersStore');

const docker: ContainersSnapshot = {
  engines: [{ engine: 'docker', running: true, canStart: false, pending: null }],
  containers: [],
} as unknown as ContainersSnapshot;

describe('ContainersStore.ready', () => {
  beforeEach(() => {
    api.listContainers.mockReset();
    api.onContainersChanged.mockReset().mockResolvedValue(() => {});
  });

  it('is false until the first snapshot arrives', async () => {
    let resolve!: (s: ContainersSnapshot) => void;
    api.listContainers.mockReturnValue(new Promise((r) => (resolve = r)));
    const store = new ContainersStore();
    const started = store.start();
    expect(store.ready).toBe(false);
    resolve(docker);
    await started;
    expect(store.ready).toBe(true);
    expect(store.available).toBe(true);
  });

  it('turns ready and notifies when the first read fails', async () => {
    api.listContainers.mockRejectedValue(new Error('no core'));
    const store = new ContainersStore();
    const seen = vi.fn();
    store.subscribe(seen);
    await store.start();
    expect(store.ready).toBe(true);
    expect(store.available).toBe(false);
    expect(seen).toHaveBeenCalledTimes(1);
  });
});

describe('ContainersStore.setWanted', () => {
  it('tells the core on each change of "some consumer wants it in a shown window"', () => {
    let setVisible: (visible: boolean) => void = () => {};
    const told: boolean[] = [];
    const store = new ContainersStore(
      (cb) => {
        setVisible = cb;
        cb(true);
        return () => {};
      },
      (w) => told.push(w),
    );
    store.setWanted('pane:1', true);
    store.setWanted('dashboard', true);
    store.setWanted('pane:1', false);
    setVisible(false);
    setVisible(true);
    store.setWanted('dashboard', false);
    expect(told).toEqual([true, false, true, false]);
  });
});

describe('ContainersStore first report', () => {
  it('reports an unwatched start too, so a reloaded page clears a core left watching', () => {
    const told: boolean[] = [];
    const store = new ContainersStore(
      (cb) => {
        cb(true);
        return () => {};
      },
      (w) => told.push(w),
    );
    store.setWanted('dashboard', false);
    store.setWanted('dashboard', false);
    expect(told).toEqual([false]);
  });
});
