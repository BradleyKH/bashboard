import type { CliCommand, CliResult } from './cli';
import type { ContainersPane } from './containersPane';
import { pinTarget, type FilesRequest } from './filesRouting';
import type { GitPane } from './gitPane';
import { mediaControl } from './mediaApi';
import type { ScratchPane } from './scratchPane';
import type { ShipPane } from './shipPane';
import type { OpenPaneOptions } from './workspace';

/** The pane methods `bb` commands call on a pane they opened or showed. */
export type GitTarget = Pick<GitPane, 'showFileHistory' | 'showCommit'>;
export type ShipTarget = Pick<ShipPane, 'showPull'>;
export type ContainersTarget = Pick<ContainersPane, 'showLogs'>;
export type ScratchTarget = Pick<ScratchPane, 'append'>;

/** The app actions `bb` commands run through; `appEvents.ts` implements it over `Workspace`. */
export interface CliTarget {
  /** Pane id (`p<n>`) of the terminal running the given pty, or null when none. */
  terminalForPty(ptyId: number): string | null;
  /** Makes the pane's tab active and the pane the source of the next split. */
  anchorOn(paneId: string): void;
  /** A request with a `range` marks those lines in the selected file's preview. */
  showFiles(req: FilesRequest, opts: OpenPaneOptions): void;
  /** The Git pane shown or opened, or null when none could be. */
  showGit(root: string, opts: OpenPaneOptions): GitTarget | null;
  showSearch(root: string, query: string, opts: OpenPaneOptions): void;
  /** A new scratch pad holding `text`; its pane id, or undefined when there was no room for one. */
  openScratch(text: string, opts: OpenPaneOptions): string | undefined;
  /** The open scratch pad in pane `paneId`, or null. */
  scratchPad(paneId: string): ScratchTarget | null;
  /** Names the pane (see `Workspace.setPaneName`); false for an unknown pane. */
  setPaneName(paneId: string, name: string): boolean;
  /** The title the pane shows (its name, else its automatic title); null for an unknown pane. */
  paneTitle(paneId: string): string | null;
  /** A terminal in `cwd` of the default profile, typing `command` once its shell is ready. */
  openTerminal(cwd: string, command: string | undefined, opts: OpenPaneOptions): void;
  openInEditor(path: string, line?: number): void;
  /**
   * The repo's Ship pane, or the Overview for null; shows an existing one (expanding it) or
   * appends a tab. Returns the pane, or null when none could be shown.
   */
  openShip(root: string | null): ShipTarget | null;
  openPorts(): void;
  /** The first Containers pane (expanding it), or a new Containers tab; null when none could be shown. */
  openContainers(): ContainersTarget | null;
  /**
   * A Local Browser pane on `url` (its start page for null), split beside the calling pane; its
   * pane id, or undefined when none opened.
   */
  openLocalBrowser(url: string | null, paneId: string, opts: OpenPaneOptions): string | undefined;
  /** A Database pane on a saved connection with `sql` in its editor, run once it connects when `run`. */
  openDatabase(connectionId: string, sql: string | null, run: boolean, opts: OpenPaneOptions): void;
  /** Sends a command's result to the core, for a command that carried a `replyId`. */
  reply(replyId: string, result: CliResult): void;
}

const OK: CliResult = { ok: true };

const fail = (message: string): CliResult => ({ ok: false, message });

/**
 * Runs one `bb` command and, when the core is waiting on it (`replyId`), answers with what came
 * of it. The answer always comes, so the core never waits out its timeout on a command the page
 * dropped or that threw.
 */
export async function runCliCommand(cmd: CliCommand, target: CliTarget): Promise<void> {
  let result: CliResult;
  try {
    result = await perform(cmd, target);
  } catch (e) {
    console.warn(`bb: ${cmd.action.kind} failed`, e);
    // The error may quote what the agent passed, so it stays in the console.
    result = fail('The Bashboard window could not run that command.');
  }
  if (cmd.replyId) target.reply(cmd.replyId, result);
}

/** Runs the command; synchronous up to the first pane method that waits, so a pane opens at once. */
async function perform(cmd: CliCommand, target: CliTarget): Promise<CliResult> {
  const { action } = cmd;
  // A pad that is written to in place needs no calling pane and moves nothing on screen.
  if (action.kind === 'scratch' && action.to) return writeScratch(action.to, action.text, action.title ?? null, target);
  // These act app-wide, as their keys do, so they need no calling pane.
  switch (action.kind) {
    case 'edit':
      target.openInEditor(action.path, action.line ?? undefined);
      return OK;
    case 'ship':
      target.openShip(action.root ?? null);
      return OK;
    case 'shipPull': {
      const pane = target.openShip(action.root);
      if (!pane) return fail('The Ship pane could not be shown.');
      const found = await pane.showPull(action.number);
      return found.found
        ? { ok: true, number: found.number, title: found.title, state: found.state }
        : fail(found.message);
    }
    case 'ports':
      target.openPorts();
      return OK;
    case 'containers':
      target.openContainers();
      return OK;
    case 'containerLogs': {
      const pane = target.openContainers();
      if (!pane) return fail('The Containers pane could not be shown.');
      return (await pane.showLogs(action.engine, action.id))
        ? OK
        : fail('The Containers pane does not list that container; it may have just been removed.');
    }
    case 'media':
      mediaControl({ kind: action.command });
      return OK;
  }

  const paneId = target.terminalForPty(cmd.ptyId);
  if (paneId === null) {
    console.warn(`bb: no pane for pty ${cmd.ptyId}; dropping ${action.kind}`);
    return fail('The pane that ran bb is no longer open.');
  }
  target.anchorOn(paneId);
  const opts: OpenPaneOptions = cmd.tab ? { tab: true } : { collapsed: cmd.collapsed };

  switch (action.kind) {
    case 'open': {
      const { folder, select } = pinTarget(action.root, action.path, action.isDir);
      const range = action.range ?? undefined;
      target.showFiles({ root: action.root, folder, select, ...(range && { range }) }, opts);
      break;
    }
    case 'git':
      target.showGit(action.root, opts);
      break;
    case 'gitLog':
      // The pane toasts its own failures; bb has already returned.
      target.showGit(action.root, opts)?.showFileHistory(action.path);
      break;
    case 'gitShow':
      target.showGit(action.root, opts)?.showCommit(action.hash);
      break;
    case 'search':
      target.showSearch(action.root, action.query ?? '', opts);
      break;
    case 'scratch':
      return newScratch(action.text, action.title ?? null, target, opts);
    case 'term':
      target.openTerminal(action.cwd, action.command ?? undefined, opts);
      break;
    case 'browse': {
      // `bb browse --shot` waits on this id to capture the pane.
      const id = target.openLocalBrowser(action.url ?? null, paneId, opts);
      return id === undefined ? fail('No Local Browser pane could be opened.') : { ok: true, id };
    }
    case 'database':
      target.openDatabase(action.connectionId, action.sql ?? null, action.run, opts);
      break;
  }
  return OK;
}

/** The reply for a pad `bb scratch` wrote to or opened; `wrote` is false when there was no text. */
function padResult(target: CliTarget, id: string, created: boolean, wrote: boolean): CliResult {
  return { ok: true, id, title: target.paneTitle(id) ?? '', created, wrote };
}

/** Appends to an existing pad (without focusing it or moving its cursor), then names it when asked. */
async function writeScratch(id: string, text: string, title: string | null, target: CliTarget): Promise<CliResult> {
  const pad = target.scratchPad(id);
  if (!pad) return fail('That scratch pad is no longer open.');
  const wrote = text !== '';
  if (wrote && !(await pad.append(text))) {
    return fail('The scratch pad could not take the text; its file may have failed to load, or it just closed.');
  }
  if (title !== null && !target.setPaneName(id, title)) return fail('That scratch pad is no longer open.');
  return padResult(target, id, false, wrote);
}

function newScratch(text: string, title: string | null, target: CliTarget, opts: OpenPaneOptions): CliResult {
  const id = target.openScratch(text, opts);
  if (id === undefined) return fail('There was no room to open a scratch pad.');
  if (title !== null) target.setPaneName(id, title);
  return padResult(target, id, true, text !== '');
}
