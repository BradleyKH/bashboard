import { invoke } from '@tauri-apps/api/core';
import type { AgentId } from './agentTable';

export type HookAgentId = AgentId;

/** Whether Codex will run the installed hooks; `unknown` when its config could not be read. */
export type CodexTrust = 'trusted' | 'untrusted' | 'unknown';

/**
 * The installed hook program against the bundled one: `outdated` covers an older build and a
 * shell script left by an earlier Bashboard, `current` the same version, and `newer` a program
 * from a newer Bashboard, which counts as installed and is never overwritten.
 */
export type HookScriptState = 'missing' | 'outdated' | 'current' | 'newer';

export interface HookInstallPreview {
  /** The agent's hook config file: `settings.json`, `hooks.json`, or `hooks/bashboard.json`. */
  settingsPath: string;
  scriptPath: string;
  /**
   * Events install would append a group to, each with the group it registers. For Claude Code,
   * also `statusLine` with the wrapped status line, here on a first install and in `updates` otherwise.
   */
  additions: Record<string, unknown>;
  /**
   * Events whose existing Bashboard handlers install would rewrite, each with those handlers as
   * install leaves them (Copilot: the event's entries). For Claude Code, also `statusLine`.
   */
  updates: Record<string, unknown>;
  alreadyInstalled: boolean;
  scriptState: HookScriptState;
  /** For each key of `updates`, its current value; a key missing here has none. */
  previous?: Record<string, unknown>;
  /** The installed hook program's version; null when it is missing or carries none. */
  installedVersion?: number | null;
  /** The hook program version this app installs. */
  bundledVersion?: number;
  /** The hook config file's text now; null when it does not exist. */
  beforeText?: string | null;
  /** The text install writes to the file; null when install leaves the file alone. */
  afterText?: string | null;
  /** Where install copies the file before overwriting it; null when it overwrites nothing. */
  backupPath?: string | null;
  /** `detected` for Claude Code, false for other agents. */
  claudeDetected: boolean;
  /** The core always sends these three; optional so hand-built previews still type-check. */
  agent?: HookAgentId;
  /** Whether the agent's home folder exists, i.e. the agent has run on this machine. */
  detected?: boolean;
  /** Codex only, once Bashboard's hooks are in `hooks.json`; null otherwise. */
  trust?: CodexTrust | null;
}

export function hookInstallPreview(agent: HookAgentId = 'claude'): Promise<HookInstallPreview> {
  return invoke<HookInstallPreview>('hooks_install_preview', { agent });
}

export interface HookInstallOutcome {
  /** Where the hook config file was copied before install overwrote it. */
  backupPath: string | null;
}

export function hookInstall(agent: HookAgentId = 'claude'): Promise<HookInstallOutcome> {
  return invoke<HookInstallOutcome>('hooks_install', { agent });
}
