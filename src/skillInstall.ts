import { invoke } from '@tauri-apps/api/core';

/** The installed skill against the bundled one; `foreign` is the user's own file by that name. */
export type SkillState = 'missing' | 'current' | 'outdated' | 'foreign';

export interface SkillStatus {
  /** Whether Claude Code has run on this machine (`~/.claude` exists). */
  detected: boolean;
  path: string;
  state: SkillState;
}

export function skillInstallStatus(): Promise<SkillStatus> {
  return invoke<SkillStatus>('skill_install_status');
}

/** Resolves to the line `bb skill install` would print. */
export function skillInstall(): Promise<string> {
  return invoke<string>('skill_install');
}
