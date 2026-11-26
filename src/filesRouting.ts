/**
 * Where a Files request goes, and the path text it produces (docs/design/files.md section 4.12).
 */

import { samePath } from './favorites';
import { relativeWithin } from './filesModel';

export interface FilesPaneInfo {
  paneId: string;
  root: string;
  folder: string;
}

export interface FilesRequest {
  root: string;
  folder: string;
  /** Absolute path of the entry to select. */
  select?: string;
}

/**
 * Reuse a Files pane already showing the request's repo (preferring one already in that folder),
 * else open a new one.
 */
export function routeFilesRequest(
  panes: readonly FilesPaneInfo[],
  req: FilesRequest,
): { reuse: string } | { open: true } {
  const sameRepo = panes.filter((p) => samePath(p.root, req.root));
  const hit = sameRepo.find((p) => samePath(p.folder, req.folder)) ?? sameRepo[0];
  return hit ? { reuse: hit.paneId } : { open: true };
}

function parentOf(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, '');
  const idx = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  if (idx < 0) return trimmed;
  const head = trimmed.slice(0, idx);
  if (head === '') return '/';
  return /^[A-Za-z]:$/.test(head) ? `${head}${path.includes('\\') ? '\\' : '/'}` : head;
}

/** A folder pin shows that folder; a file pin shows its folder and selects the file. */
export function pinTarget(
  _root: string,
  absolutePath: string,
  isDir: boolean,
): { folder: string; select?: string } {
  return isDir ? { folder: absolutePath } : { folder: parentOf(absolutePath), select: absolutePath };
}

/** Forward-slash path relative to the repo root, or the absolute path when outside it. */
export function insertPathText(root: string, path: string): string {
  const rel = relativeWithin(root, path);
  if (rel === null) return path;
  return rel === '' ? '.' : rel;
}

/** The target terminal's shell profile id, and whether Claude Code is running in it. */
export interface PathProfile {
  shell: string;
  claudeCode: boolean;
}

export function pathProfileFor(
  profileId: string | undefined,
  fallbackId: string,
  claudeCode: boolean,
): PathProfile {
  return { shell: profileId ?? fallbackId, claudeCode };
}

const SAFE_PATH = /^[A-Za-z0-9._\-/:@+]+$/;

function absoluteText(path: string, profile: PathProfile): string {
  let p = path.replace(/\\/g, '/');
  const root = /^[A-Za-z]:\/*$/.test(p) || /^\/+$/.test(p);
  p = root ? p.replace(/\/+$/, '/') : p.replace(/\/+$/, '');
  return backslashesFor(p, profile);
}

// Command Prompt built-ins reject forward slashes in paths; Claude Code running under cmd
// takes them fine.
function backslashesFor(text: string, profile: PathProfile): string {
  return profile.shell === 'cmd' && !profile.claudeCode ? text.replace(/\//g, '\\') : text;
}

function quoteFor(text: string, shell: string): string | null {
  if (SAFE_PATH.test(text.replace(/\\/g, '/'))) return text;
  if (CONTROL.test(text)) return ANSI_C_SHELLS.has(shell) ? ansiCQuote(text) : null;
  switch (shell) {
    case 'pwsh':
    case 'powershell':
      // PowerShell also ends a single-quoted string at any of its four typographic single
      // quotes, and a doubled one stands for itself.
      return `'${text.replace(/['‘’‚‛]/g, '$&$&')}'`;
    case 'cmd':
      // Command Prompt has no escape inside double quotes. Windows names never hold one, but a
      // branch name can.
      return text.includes('"') ? null : `"${text}"`;
    default:
      return `'${text.replace(/'/g, "'\\''")}'`;
  }
}

// A control character inside quotes still reaches the shell as a keystroke (ESC, ^A, CR), so a
// name holding one is spelled out in ANSI-C quoting where the shell has it, and refused elsewhere.
const CONTROL = /[\x00-\x1f\x7f-\x9f]/;
const ANSI_C_SHELLS: ReadonlySet<string> = new Set(['gitBash', 'bash', 'zsh', 'ksh', 'mksh']);

// Three-digit octal UTF-8 byte escapes: macOS's bash 3.2 has no `\u`, and ksh93 reads every hex
// digit after `\x`, so `\x0bc` would swallow the `c`.
function ansiCQuote(text: string): string {
  const encoder = new TextEncoder();
  let out = '';
  for (const ch of text) {
    if (ch === '\\' || ch === "'") out += `\\${ch}`;
    else if (CONTROL.test(ch)) {
      for (const b of encoder.encode(ch)) out += `\\${b.toString(8).padStart(3, '0')}`;
    } else out += ch;
  }
  return `$'${out}'`;
}

/**
 * Text for inserting paths into a terminal (docs/design/terminal.md section 4.4). Paths inside
 * `baseRoot` are relative; the caller picks the base: a drop passes the
 * target terminal's repo, Insert path the source pane's root. Slashes (backslashes for Command
 * Prompt without Claude Code, forward slashes otherwise) and quoting follow `profile`, which is
 * always the target terminal's. Null when a path holds a control character the shell cannot
 * quote.
 */
export function pathInsertText(
  paths: readonly string[],
  baseRoot: string | null,
  profile: PathProfile,
): string | null {
  if (paths.length === 0) return '';
  const parts: string[] = [];
  for (const path of paths) {
    const rel = baseRoot === null ? null : relativeWithin(baseRoot, path);
    const text = rel === null ? absoluteText(path, profile) : rel === '' ? '.' : backslashesFor(rel, profile);
    const quoted = quoteFor(text, profile.shell);
    if (quoted === null) return null;
    parts.push(quoted);
  }
  return `${parts.join(' ')} `;
}

/**
 * A branch name for Insert name, quoted for the target shell as a path is, so a name such as
 * `fix$(cmd)` cannot run anything. Claude Code reads the line as a prompt rather than shell
 * syntax, so it gets the name as typed. Null as for `pathInsertText`.
 */
export function nameInsertText(name: string, profile: PathProfile): string | null {
  return profile.claudeCode ? name : quoteFor(name, profile.shell);
}
