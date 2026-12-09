import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { RegistryPush, registryEntry, type PaneRegistryEntry, type RegistryPaneInput } from './paneRegistryModel';

const base: RegistryPaneInput = {
  id: 'p1',
  kind: 'terminal',
  tab: 'Main',
  inActiveTab: true,
  name: null,
  autoTitle: 'api',
  cwd: 'C:\\work\\api',
  focused: true,
  collapsed: false,
};

describe('registryEntry', () => {
  it('carries a terminal with its pty and access flags', () => {
    const e = registryEntry({ ...base, name: 'API', ptyId: 7, agent: true, openedByCli: true, agentsAllowed: true });
    expect(e).toEqual({
      id: 'p1',
      kind: 'terminal',
      tab: 'Main',
      name: 'API',
      title: 'api',
      cwd: 'C:\\work\\api',
      ptyId: 7,
      command: null,
      ports: [],
      agent: true,
      focused: true,
      collapsed: false,
      scratchEmpty: false,
      inActiveTab: true,
      openedByCli: true,
      agentsAllowed: true,
    });
  });

  it('reports the launch command only while the terminal is busy', () => {
    expect(registryEntry({ ...base, launchCommand: 'ping -t localhost', busy: true }).command).toBe('ping -t localhost');
    expect(registryEntry({ ...base, launchCommand: 'ping -t localhost', busy: false }).command).toBeNull();
    expect(registryEntry({ ...base, busy: true }).command).toBeNull();
  });

  it('gives no other kind a pty, a command, or access', () => {
    const e = registryEntry({
      ...base,
      id: 'v2',
      kind: 'scratch',
      ptyId: 3,
      launchCommand: 'x',
      busy: true,
      agent: true,
      openedByCli: true,
      agentsAllowed: true,
      empty: true,
    });
    expect(e).toMatchObject({ ptyId: null, command: null, agent: false, openedByCli: false, agentsAllowed: false, scratchEmpty: true });
    expect(registryEntry({ ...base, kind: 'git', empty: true }).scratchEmpty).toBe(false);
  });

  it('defaults a terminal with no pty yet to null', () => {
    expect(registryEntry(base).ptyId).toBeNull();
  });
});

describe('RegistryPush', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  function setup(entries: () => PaneRegistryEntry[], send = vi.fn(() => Promise.resolve())) {
    return { push: new RegistryPush(entries, send, 200), send };
  }

  it('sends once after changes settle', () => {
    let current = [registryEntry(base)];
    const { push, send } = setup(() => current);
    push.schedule();
    vi.advanceTimersByTime(100);
    current = [registryEntry({ ...base, focused: false })];
    push.schedule();
    vi.advanceTimersByTime(199);
    expect(send).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(send).toHaveBeenCalledTimes(1);
    expect(send).toHaveBeenCalledWith(current);
  });

  it('skips a snapshot equal to the last one sent', () => {
    const { push, send } = setup(() => [registryEntry(base)]);
    push.flush();
    push.schedule();
    vi.advanceTimersByTime(200);
    expect(send).toHaveBeenCalledTimes(1);
  });

  it('retries after a failed send', async () => {
    const send = vi.fn(() => Promise.reject(new Error('no core')));
    const { push } = setup(() => [registryEntry(base)], send);
    push.flush();
    await vi.runAllTimersAsync();
    push.flush();
    expect(send).toHaveBeenCalledTimes(2);
  });

  it('flushes at once and cancels a pending timer', () => {
    let current = [registryEntry(base)];
    const { push, send } = setup(() => current);
    push.flush();
    current = [registryEntry({ ...base, focused: false })];
    push.schedule();
    push.flush();
    expect(send).toHaveBeenCalledTimes(2);
    expect(send).toHaveBeenLastCalledWith(current);
    vi.advanceTimersByTime(200);
    expect(send).toHaveBeenCalledTimes(2);
  });

  it('cancels a pending timer even when the flushed snapshot is unchanged', () => {
    const { push, send } = setup(() => [registryEntry(base)]);
    push.flush();
    push.schedule();
    push.flush();
    vi.advanceTimersByTime(200);
    expect(send).toHaveBeenCalledTimes(1);
  });

  it('retries a failed immediate flush on the next change', async () => {
    const send = vi.fn(() => Promise.reject(new Error('no core')));
    const { push } = setup(() => [registryEntry(base)], send);
    push.schedule();
    push.flush();
    await vi.runAllTimersAsync();
    push.schedule();
    vi.advanceTimersByTime(200);
    expect(send).toHaveBeenCalledTimes(2);
  });
});
