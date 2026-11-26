import {
  EMPTY_SNAPSHOT,
  listContainers,
  onContainersChanged,
  watchContainers,
  type ContainersSnapshot,
} from './containers';
import { watchWindowVisibility, type VisibilityWatch } from './windowVisibility';

/**
 * The latest container snapshot, shared by the Containers panes and the dashboard section. It
 * tells the core whether any consumer shows the state in a shown window, since the core probes a
 * stopped engine often only then.
 */
export class ContainersStore {
  private snapshot: ContainersSnapshot = EMPTY_SNAPSHOT;
  private loaded = false;
  private readonly subscribers = new Set<(s: ContainersSnapshot) => void>();
  private readonly wanted = new Set<string>();
  private windowShown = true;
  private watchingWindow = false;
  /** Undefined until the first send, so a reloaded page corrects a core left watching. */
  private sent: boolean | undefined;

  constructor(
    private readonly watchVisibility: VisibilityWatch = watchWindowVisibility,
    private readonly tellCore: (watching: boolean) => void = watchContainers,
  ) {}

  /** Loads the first snapshot and follows `containers://changed`; never throws outside Tauri. */
  async start(): Promise<void> {
    await onContainersChanged((s) => this.set(s));
    try {
      this.set(await listContainers());
    } catch {
      // No core (browser-only run) or no engine; the snapshot stays empty.
      if (!this.loaded) this.set(this.snapshot);
    }
  }

  current(): ContainersSnapshot {
    return this.snapshot;
  }

  /** False until the first snapshot (or the failure to read one) is in. */
  get ready(): boolean {
    return this.loaded;
  }

  /** True when at least one engine's CLI exists. */
  get available(): boolean {
    return this.snapshot.engines.length > 0;
  }

  /** Each consumer turns its own `key` on and off; the core is watched while any key is on. */
  setWanted(key: string, wanted: boolean): void {
    if (wanted) this.wanted.add(key);
    else this.wanted.delete(key);
    if (!this.watchingWindow) {
      // The store lives for the whole session, so the watch is never released.
      this.watchingWindow = true;
      this.watchVisibility((visible) => {
        this.windowShown = visible;
        this.sync();
      });
    }
    this.sync();
  }

  private sync(): void {
    const watching = this.wanted.size > 0 && this.windowShown;
    if (watching === this.sent) return;
    this.sent = watching;
    this.tellCore(watching);
  }

  /** Does not call back immediately. */
  subscribe(cb: (s: ContainersSnapshot) => void): () => void {
    this.subscribers.add(cb);
    return () => this.subscribers.delete(cb);
  }

  private set(s: ContainersSnapshot): void {
    this.snapshot = s;
    this.loaded = true;
    for (const cb of [...this.subscribers]) cb(s);
  }
}
