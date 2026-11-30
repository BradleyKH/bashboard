import { describe, expect, it } from 'vitest';
import { gitRow, hooksRow, shellRow, skillRow } from './setupStatusModel';
import type { HookInstallPreview } from './hookInstall';
import type { ShellIntegrationPreview } from './shellIntegration';
import type { SkillStatus } from './skillInstall';

const preview = (over: Partial<ShellIntegrationPreview>): ShellIntegrationPreview => ({
  shell: 'gitBash',
  path: '~/.bashrc',
  status: 'missing',
  block: '',
  createsFile: false,
  createsBashProfile: false,
  warning: null,
  ...over,
});

const hooks = (over: Partial<HookInstallPreview>): HookInstallPreview => ({
  settingsPath: '',
  scriptPath: '',
  additions: {},
  updates: {},
  alreadyInstalled: false,
  scriptState: 'missing',
  claudeDetected: true,
  ...over,
});

describe('gitRow', () => {
  it('offers the installer when there is one, else the download page', () => {
    expect(gitRow({ gitFound: false, installer: 'winget', installCommand: null }).fix?.kind).toBe('gitInstall');
    expect(gitRow({ gitFound: false, installer: null, installCommand: null }).fix?.kind).toBe('gitDownload');
  });

  it('is ok when found, and unknown without an answer', () => {
    expect(gitRow({ gitFound: true, installer: null, installCommand: null })).toMatchObject({ level: 'ok' });
    expect(gitRow({ gitFound: true, installer: null, installCommand: null }).fix).toBeUndefined();
    expect(gitRow(null).level).toBe('info');
  });

  it('names Git Bash only on Windows', () => {
    expect(gitRow({ gitFound: false, installer: 'winget', installCommand: null }, 'windows').label).toBe('Git Bash');
    const mac = gitRow({ gitFound: false, installer: 'xcodeSelect', installCommand: null }, 'macos');
    expect(mac).toMatchObject({ label: 'Git', text: 'Not found; the Git pane and worktrees need it' });
    expect(mac.fix?.kind).toBe('gitInstall');
  });

  it('offers to copy the distro command on Linux, else the download page', () => {
    const cmd = 'sudo apt install git';
    const row = gitRow({ gitFound: false, installer: null, installCommand: cmd }, 'linux');
    expect(row).toMatchObject({ label: 'Git', level: 'missing' });
    expect(row.text).toContain(cmd);
    expect(row.fix).toEqual({ kind: 'gitCopy', command: cmd, label: 'Copy command' });
    const unknown = gitRow({ gitFound: false, installer: null, installCommand: null }, 'linux');
    expect(unknown.fix?.kind).toBe('gitDownload');
    expect(gitRow({ gitFound: true, installer: null, installCommand: cmd }, 'linux').fix).toBeUndefined();
  });

  it('keeps the Windows row unchanged', () => {
    expect(gitRow({ gitFound: false, installer: 'winget', installCommand: null }, 'windows')).toEqual({
      id: 'git',
      label: 'Git Bash',
      level: 'missing',
      text: 'Not found; Git Bash panes and the Git pane need it',
      fix: { kind: 'gitInstall', label: 'Install' },
    });
  });
});

describe('shellRow', () => {
  it('offers an install or update when the lines are missing or old', () => {
    expect(shellRow('gitBash', 'Git Bash', preview({ status: 'missing' }), true).fix).toEqual({ kind: 'shell', shell: 'gitBash', label: 'Install' });
    expect(shellRow('gitBash', 'Git Bash', preview({ status: 'outdated' }), true).fix?.label).toBe('Update');
  });

  it('has no fix for installed, hand-added, or customized lines', () => {
    for (const status of ['installed', 'handAdded', 'custom'] as const) {
      expect(shellRow('gitBash', 'Git Bash', preview({ status }), true).fix).toBeUndefined();
    }
  });

  it('keeps a warning in the text and downgrades ok to info', () => {
    const row = shellRow('gitBash', 'Git Bash', preview({ status: 'installed', warning: 'No ~/.bash_profile.' }), true);
    expect(row.level).toBe('info');
    expect(row.text).toContain('No ~/.bash_profile.');
  });

  it('warns only for the default shell, but offers the install for every shell', () => {
    expect(shellRow('gitBash', 'Git Bash', preview({ status: 'missing' }), true).level).toBe('missing');
    const other = shellRow('gitBash', 'Git Bash', preview({ status: 'missing' }), false);
    expect(other.level).toBe('info');
    expect(other.fix?.label).toBe('Install');
  });

  it('shows a rejection message', () => {
    expect(shellRow('gitBash', 'Git Bash', 'cannot read', true)).toMatchObject({ level: 'info', text: 'cannot read' });
  });
});

describe('hooksRow', () => {
  it('offers the install only when Claude Code has run', () => {
    expect(hooksRow('claude', hooks({}))).toMatchObject({ id: 'hooks:claude', label: 'Claude Code hooks' });
    expect(hooksRow('claude', hooks({})).fix).toEqual({ kind: 'hooks', agent: 'claude', label: 'Install' });
    expect(hooksRow('claude', hooks({ claudeDetected: false })).fix).toBeUndefined();
    expect(hooksRow('claude', hooks({ alreadyInstalled: true })).level).toBe('ok');
    expect(hooksRow('claude', null).level).toBe('info');
  });

  it('names the agent and marks Codex as a preview', () => {
    const row = hooksRow('codex', hooks({ agent: 'codex', detected: true, claudeDetected: false }));
    expect(row).toMatchObject({ id: 'hooks:codex', label: 'Codex hooks (preview)', level: 'missing' });
    expect(row.fix).toEqual({ kind: 'hooks', agent: 'codex', label: 'Install' });
    expect(row.text).toContain('Codex');
  });

  it('has no install when the agent has not run', () => {
    const row = hooksRow('copilot', hooks({ agent: 'copilot', detected: false, claudeDetected: false }));
    expect(row.fix).toBeUndefined();
    expect(row.text).toBe('Copilot has not run on this machine');
  });

  it('offers an update when only the hook program is out of date', () => {
    const row = hooksRow('claude', hooks({ scriptState: 'outdated' }));
    expect(row).toMatchObject({ level: 'missing', text: expect.stringContaining('Out of date') });
    expect(row.fix).toEqual({ kind: 'hooks', agent: 'claude', label: 'Update' });
  });

  it('offers an update when registered entries run an older command', () => {
    const row = hooksRow('claude', hooks({ scriptState: 'current', updates: { Stop: [{}] } }));
    expect(row).toMatchObject({ level: 'missing', text: expect.stringContaining('Out of date') });
    expect(row.fix).toEqual({ kind: 'hooks', agent: 'claude', label: 'Update' });
  });

  it('reports a newer hook program from another build as installed', () => {
    expect(hooksRow('claude', hooks({ alreadyInstalled: true, scriptState: 'newer' }))).toMatchObject({
      level: 'ok',
      text: 'Installed',
    });
  });

  it('reports Codex hooks installed but not yet trusted', () => {
    const base = { agent: 'codex' as const, detected: true, alreadyInstalled: true };
    const row = hooksRow('codex', hooks({ ...base, trust: 'untrusted' }));
    expect(row).toMatchObject({ level: 'info' });
    expect(row.text).toContain('not yet trusted');
    expect(row.fix).toBeUndefined();
    expect(hooksRow('codex', hooks({ ...base, trust: 'trusted' }))).toMatchObject({ level: 'ok', text: 'Installed' });
    expect(hooksRow('codex', hooks({ ...base, trust: 'unknown' })).level).toBe('info');
  });
});

describe('skillRow', () => {
  const status = (over: Partial<SkillStatus>): SkillStatus => ({
    detected: true,
    path: '~/.claude/skills/bashboard/SKILL.md',
    state: 'missing',
    ...over,
  });

  it('has no row until Claude Code has run here, or when the check failed', () => {
    expect(skillRow(status({ detected: false }))).toBeNull();
    expect(skillRow(null)).toBeNull();
  });

  it('offers a missing skill without a warning', () => {
    const row = skillRow(status({}));
    expect(row).toMatchObject({ id: 'skill:claude', label: 'Claude Code skill', level: 'info' });
    expect(row?.fix).toEqual({ kind: 'skill', label: 'Install' });
  });

  it('warns about an outdated skill and offers Update', () => {
    const row = skillRow(status({ state: 'outdated' }));
    expect(row?.level).toBe('missing');
    expect(row?.fix).toEqual({ kind: 'skill', label: 'Update' });
  });

  it('reports a current skill as installed and leaves a foreign one alone', () => {
    expect(skillRow(status({ state: 'current' }))).toMatchObject({ level: 'ok' });
    const foreign = skillRow(status({ state: 'foreign' }));
    expect(foreign?.level).toBe('info');
    expect(foreign?.fix).toBeUndefined();
  });
});
