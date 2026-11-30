import type { GitInstallStatus } from './gitInstall';
import { platformOs, type Os } from './platform';
import { agentName, isPreviewAgent } from './agentNames';
import type { HookInstallPreview } from './hookInstall';
import { hookAction } from './hookInstallModel';
import type { AgentId } from './savedWorkspace';
import type { IntegrationShell, ShellIntegrationPreview } from './shellIntegration';
import type { SkillStatus } from './skillInstall';

export type StatusLevel = 'ok' | 'missing' | 'info';

export type StatusFix =
  | { kind: 'gitInstall' }
  | { kind: 'gitDownload' }
  | { kind: 'gitCopy'; command: string }
  | { kind: 'shell'; shell: IntegrationShell }
  | { kind: 'hooks'; agent: AgentId }
  | { kind: 'skill' };

/** One line of the Help tab's setup status (docs/design/app.md section 4.18). */
export interface StatusRow {
  id: string;
  label: string;
  level: StatusLevel;
  text: string;
  fix?: StatusFix & { label: string };
}

/** Git Bash on Windows, where it is also the default shell; Git elsewhere. */
export function gitRow(status: GitInstallStatus | null, os: Os = platformOs()): StatusRow {
  const windows = os === 'windows';
  const base = { id: 'git', label: windows ? 'Git Bash' : 'Git' };
  if (!status) return { ...base, level: 'info', text: 'Could not check' };
  if (status.gitFound) return { ...base, level: 'ok', text: 'Installed' };
  const need = windows ? 'Git Bash panes and the Git pane need it' : 'the Git pane and worktrees need it';
  if (!status.installer && status.installCommand) {
    return {
      ...base,
      level: 'missing',
      text: `Not found; ${need}. Run: ${status.installCommand}`,
      fix: { kind: 'gitCopy', command: status.installCommand, label: 'Copy command' },
    };
  }
  return {
    ...base,
    level: 'missing',
    text: `Not found; ${need}`,
    fix: status.installer ? { kind: 'gitInstall', label: 'Install' } : { kind: 'gitDownload', label: 'Download' },
  };
}

/**
 * `preview` is the core's answer, or the message it rejected with. Only the default shell's
 * missing lines are a warning; the others are offered without one.
 */
export function shellRow(
  shell: IntegrationShell,
  name: string,
  preview: ShellIntegrationPreview | string,
  isDefault: boolean,
): StatusRow {
  const base = { id: `shell:${shell}`, label: `${name} integration` };
  if (typeof preview === 'string') return { ...base, level: 'info', text: preview };
  const warning = preview.warning ? ` ${preview.warning}` : '';
  const needed: StatusLevel = isDefault ? 'missing' : 'info';
  switch (preview.status) {
    case 'installed':
      return { ...base, level: preview.warning ? 'info' : 'ok', text: `Installed in ${preview.path}.${warning}` };
    case 'handAdded':
      return { ...base, level: preview.warning ? 'info' : 'ok', text: `Added by hand in ${preview.path}.${warning}` };
    case 'custom':
      return { ...base, level: 'info', text: `Customized in ${preview.path}; update it by hand.${warning}` };
    case 'outdated':
      return {
        ...base,
        level: needed,
        text: `Out of date in ${preview.path}.${warning}`,
        fix: { kind: 'shell', shell, label: 'Update' },
      };
    case 'missing':
      return {
        ...base,
        level: needed,
        text: isDefault
          ? `Not set up; new panes won't open in the current folder. Adds lines to ${preview.path}.${warning}`
          : `Not set up. Adds lines to ${preview.path}.${warning}`,
        fix: { kind: 'shell', shell, label: 'Install' },
      };
  }
}

/** One agent's hooks line; `preview` is null when the core could not be asked. */
export function hooksRow(agent: AgentId, preview: HookInstallPreview | null): StatusRow {
  const name = agentName(agent);
  const base = { id: `hooks:${agent}`, label: `${name} hooks${isPreviewAgent(agent) ? ' (preview)' : ''}` };
  if (!preview) return { ...base, level: 'info', text: 'Could not check' };
  if (preview.alreadyInstalled) {
    if (preview.trust === 'untrusted') {
      return { ...base, level: 'info', text: `Installed, not yet trusted; ${name} will ask to trust the hook on its next start` };
    }
    if (preview.trust === 'unknown') {
      return { ...base, level: 'info', text: `Installed; could not read ${name}'s config to confirm it trusts the hook` };
    }
    return { ...base, level: 'ok', text: 'Installed' };
  }
  if (!(preview.detected ?? preview.claudeDetected)) {
    return { ...base, level: 'info', text: `${name} has not run on this machine` };
  }
  if (hookAction(preview) === 'update') {
    return {
      ...base,
      level: 'missing',
      text: 'Out of date; Update brings the hook entries and hook program current',
      fix: { kind: 'hooks', agent, label: 'Update' },
    };
  }
  return {
    ...base,
    level: 'missing',
    text: `Not installed; terminals won't show when ${name} is waiting or done`,
    fix: { kind: 'hooks', agent, label: 'Install' },
  };
}

/**
 * The Claude Code skill that teaches `bb`, or null when there is no row: Claude Code has not run
 * here, or the status could not be read. Optional, since the hooks' session-start note already
 * names the main commands, so a missing skill is offered without a warning.
 */
export function skillRow(status: SkillStatus | null): StatusRow | null {
  if (!status?.detected) return null;
  const base = { id: 'skill:claude', label: 'Claude Code skill' };
  switch (status.state) {
    case 'current':
      return { ...base, level: 'ok', text: `Installed in ${status.path}` };
    case 'foreign':
      return { ...base, level: 'info', text: `${status.path} is your own skill, so Bashboard leaves it alone` };
    case 'outdated':
      return {
        ...base,
        level: 'missing',
        text: `Out of date in ${status.path}`,
        fix: { kind: 'skill', label: 'Update' },
      };
    case 'missing':
      return {
        ...base,
        level: 'info',
        text: `Not installed; teaches Claude the bb commands, waiting on CI, and checking branch size. Writes ${status.path}`,
        fix: { kind: 'skill', label: 'Install' },
      };
  }
}
