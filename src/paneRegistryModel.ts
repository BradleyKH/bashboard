import type { PaneKind } from './paneKinds';

/**
 * The page's panes as the core's pane registry takes them, for `bb panes`, `bb term read`, and
 * `bb term send` (docs/design/app.md section 3.37). No DOM. The core answers `bb` from the last
 * snapshot pushed and lays its own facts over it (ports, agent sessions, the running process), so
 * a stale field here is corrected there rather than trusted.
 */

/** One pane on the wire; the core's `PaneEntry`, field for field. */
export interface PaneRegistryEntry {
  id: string;
  kind: PaneKind;
  tab: string;
  name: string | null;
  title: string;
  cwd: string | null;
  ptyId: number | null;
  command: string | null;
  ports: number[];
  agent: boolean;
  focused: boolean;
  collapsed: boolean;
  scratchEmpty: boolean;
  inActiveTab: boolean;
  openedByCli: boolean;
  agentsAllowed: boolean;
}

/** What the workspace knows of one pane. */
export interface RegistryPaneInput {
  id: string;
  kind: PaneKind;
  /** The tab's shown title. */
  tab: string;
  inActiveTab: boolean;
  /** The user's name for the pane, or null. */
  name: string | null;
  /** The title the pane shows without a name. */
  autoTitle: string;
  cwd: string | null;
  focused: boolean;
  collapsed: boolean;
  /** The rest apply to terminals only. */
  ptyId?: number | null;
  /** The command a `bb term -- <command>` pane was opened to run. */
  launchCommand?: string | null;
  /** Whether the terminal's status is working. */
  busy?: boolean;
  agent?: boolean;
  openedByCli?: boolean;
  agentsAllowed?: boolean;
  /** Scratch pads only. */
  empty?: boolean;
}

/**
 * One registry entry per pane. A launch command counts as the running command only while the
 * terminal is busy; once it finishes the shell is back at its prompt. The access flags belong to
 * terminals, so no other kind can carry them to the core.
 */
export function registryEntry(p: RegistryPaneInput): PaneRegistryEntry {
  const terminal = p.kind === 'terminal';
  return {
    id: p.id,
    kind: p.kind,
    tab: p.tab,
    name: p.name,
    title: p.autoTitle,
    cwd: p.cwd,
    ptyId: terminal ? (p.ptyId ?? null) : null,
    command: terminal && p.busy && p.launchCommand ? p.launchCommand : null,
    ports: [],
    agent: terminal && p.agent === true,
    focused: p.focused,
    collapsed: p.collapsed,
    scratchEmpty: p.kind === 'scratch' && p.empty === true,
    inActiveTab: p.inActiveTab,
    openedByCli: terminal && p.openedByCli === true,
    agentsAllowed: terminal && p.agentsAllowed === true,
  };
}

/** How long pane changes settle before the snapshot goes to the core. */
export const REGISTRY_PUSH_MS = 200;

/**
 * Debounces snapshots to the core and drops one equal to the last sent, since every focus change
 * and status tick notifies the workspace. A failed send is forgotten, so the next change retries.
 */
export class RegistryPush {
  private timer: ReturnType<typeof setTimeout> | null = null;
  private lastSent: string | null = null;

  constructor(
    private readonly build: () => PaneRegistryEntry[],
    private readonly send: (entries: PaneRegistryEntry[]) => Promise<void>,
    private readonly delayMs = REGISTRY_PUSH_MS,
  ) {}

  schedule(): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = setTimeout(() => {
      this.timer = null;
      this.flush();
    }, this.delayMs);
  }

  /**
   * Sends now when the snapshot changed since the last send, dropping a pending timer since this
   * snapshot supersedes it. A `bb` command can arrive right after a pane opens or closes, so those
   * changes cannot wait out the debounce.
   */
  flush(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    const entries = this.build();
    const key = JSON.stringify(entries);
    if (key === this.lastSent) return;
    this.lastSent = key;
    this.send(entries).catch(() => {
      if (this.lastSent === key) this.lastSent = null;
    });
  }
}
