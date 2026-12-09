import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type { Engine } from './containers';
import type { LineRange } from './lineRange';

/**
 * A resolved `bb` request; mirrors `CliAction` in the Rust core (docs/design/app.md section 3.13).
 */
export type CliAction =
  | { kind: 'open'; path: string; isDir: boolean; root: string; range?: LineRange | null }
  | { kind: 'edit'; path: string; line?: number | null }
  | { kind: 'git'; root: string }
  | { kind: 'gitLog'; root: string; path: string }
  | { kind: 'gitShow'; root: string; hash: string }
  | { kind: 'search'; root: string; query?: string | null }
  /** From `bb scratch`, through the core's `/pane` route, with a reply; `to` is the pane id of the pad to append to. */
  | { kind: 'scratch'; text: string; to?: string | null; title?: string | null }
  | { kind: 'term'; cwd: string; command?: string | null }
  | { kind: 'ship'; root?: string | null }
  /** From `bb ship pr`, through the core's `/pane` route, with a reply. */
  | { kind: 'shipPull'; root: string; number: number }
  | { kind: 'ports' }
  | { kind: 'containers' }
  /** From `bb containers logs`, through the core's `/pane` route, with a reply. */
  | { kind: 'containerLogs'; engine: Engine; id: string }
  | { kind: 'media'; command: 'playPause' | 'next' | 'previous' }
  | { kind: 'browse'; url?: string | null }
  /** From `bb db open`, through the core's `/db` route. */
  | { kind: 'database'; connectionId: string; sql?: string | null; run: boolean };

/** Payload of `cli://command`; `ptyId` is the core's pty id, not a `p<n>` pane id. */
export interface CliCommand {
  ptyId: number;
  collapsed: boolean;
  /** Opens the pane alone in a new tab instead of as a split of the calling pane. */
  tab: boolean;
  action: CliAction;
  /** Set when the core waits on the outcome; the page answers it through `cliReply`. */
  replyId?: string | null;
}

/**
 * What the page did with a command, for the core to report to `bb`. On success, any other fields
 * go to the caller as they are; a failure's `message` is the page's own text, printed by `bb`, so
 * it never repeats an argument the agent passed.
 */
export type CliResult = { ok: true; [field: string]: unknown } | { ok: false; message: string };

export function onCliCommand(cb: (cmd: CliCommand) => void): Promise<UnlistenFn> {
  return listen<CliCommand>('cli://command', (e) => cb(e.payload));
}

/** Answers a command that carried a `replyId` (the core's `pane_reply`). */
export function cliReply(id: string, result: CliResult): Promise<void> {
  return invoke('pane_reply', { id, result });
}
