import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Listener } from './ports';
import { PortsStore } from './portsStore';

describe('PortsStore', () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  function setup() {
    let setVisible: (visible: boolean) => void = () => {};
    const load = vi.fn(async (): Promise<Listener[]> => []);
    const store = new PortsStore((cb) => {
      setVisible = cb;
      cb(true);
      return () => {};
    }, load);
    return { store, load, setVisible: (v: boolean) => setVisible(v) };
  }

  it('polls only while a consumer wants the list and the window is shown', async () => {
    const { store, load, setVisible } = setup();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(load).not.toHaveBeenCalled();

    store.setWanted('pane:1', true);
    expect(load).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(3000);
    expect(load).toHaveBeenCalledTimes(2);

    setVisible(false);
    await vi.advanceTimersByTimeAsync(30_000);
    expect(load).toHaveBeenCalledTimes(2);

    // Shown again: polls at once, then on the interval.
    setVisible(true);
    expect(load).toHaveBeenCalledTimes(3);
    await vi.advanceTimersByTimeAsync(3000);
    expect(load).toHaveBeenCalledTimes(4);

    store.setWanted('pane:1', false);
    await vi.advanceTimersByTimeAsync(30_000);
    expect(load).toHaveBeenCalledTimes(4);
  });
});
