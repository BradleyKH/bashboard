// The page's side of a proposed connection (`bb db add`, `bb db import`; docs/design/database.md
// section 4.33): the core holds the proposal, and its password, while the connection dialog
// shows the draft; the dialog's Save or Cancel then settles it with the core. A password never
// reaches the page.
import { ConnectionDialog, askFileCredentials } from './connectionDialog';
import { matchSaved, normalizeProposal, type NormalizedProposal } from './connectionProposalModel';
import type { Connection } from './connectionsModel';
import { connectionsStore } from './connectionsStore';
import {
  NEEDS_FILE_PERMISSION,
  dbImportScan,
  dbProposalSettle,
  dbProposalsPending,
  dbProposeString,
  type Proposal,
  type ProposalEvent,
} from './databaseApi';
import { RepoImportDialog } from './repoImportDialog';

/** Takes the candidates of a bulk proposal and settles each through `settleProposal`. */
export type BulkHandler = (proposals: NormalizedProposal[]) => void;

/** `bb db import` sends its candidates as one bulk proposal, which opens the same list as the pane's button. */
let bulkHandler: BulkHandler | null = (proposals) => void showCandidateList(null, proposals);
/** One dialog at a time: each proposal waits for the one before it. */
let queue: Promise<void> = Promise.resolve();
/** Proposals taken up and not yet settled; the event and the pending list can carry the same one. */
const inFlight = new Set<string>();

/** With no handler (null), a bulk proposal settles each of its candidates as cancelled. */
export function setBulkHandler(handler: BulkHandler | null): void {
  bulkHandler = handler;
}

function errorText(e: unknown): string {
  return typeof e === 'string' ? e : e instanceof Error ? e.message : String(e);
}

/**
 * Tells the core the outcome: the saved connection, or null when cancelled (the core then wipes
 * the password). On Linux with no keyring the core can refuse to keep the password in a file
 * until the user allows it; declining settles with the password not saved.
 */
export async function settleProposal(proposalId: string, saved: Connection | null): Promise<void> {
  // An empty id is a candidate the core is not holding.
  if (!proposalId) return;
  const id = saved?.id ?? null;
  const name = saved?.name ?? null;
  const keep = saved?.savePassword ?? false;
  try {
    try {
      await dbProposalSettle(proposalId, id, name, keep);
    } catch (e) {
      if (saved === null || errorText(e) !== NEEDS_FILE_PERMISSION) throw e;
      const allowed = await askFileCredentials();
      await dbProposalSettle(proposalId, id, name, allowed && keep, allowed);
    }
  } catch (e) {
    console.warn('settling the proposed connection failed:', e);
  } finally {
    inFlight.delete(proposalId);
  }
}

/** Opens the connection dialog for a proposal: the saved connection, or null when cancelled. */
async function openProposal(p: NormalizedProposal): Promise<Connection | null> {
  try {
    // The saved list must be in for the match and for the dialog's id check.
    await connectionsStore.load();
    const existing = matchSaved(p.draft, connectionsStore.list()) ?? undefined;
    return await new ConnectionDialog().openDraft(p.draft, {
      proposalId: p.proposalId,
      passwordFound: p.passwordFound,
      ignored: p.ignored,
      source: p.source,
      engineGuessed: p.engineGuessed,
      existing,
    });
  } catch (e) {
    console.warn('showing the proposed connection failed:', e);
    return null;
  }
}

/** One proposal, start to finish: the dialog, then the outcome to the core. */
export async function showProposal(p: NormalizedProposal): Promise<void> {
  await settleProposal(p.proposalId, await openProposal(p));
}

/**
 * A connection string typed into a new connection's dialog: the core parses it and holds it as a
 * proposal, then `handOff` closes the typing dialog and the proposal's own dialog takes over, so
 * the password stays in the core as it does for `bb db add`. Rejects with the parser's message
 * before `handOff`, leaving the typing dialog open to show it.
 */
export async function openConnectionString(
  text: string,
  engine: 'postgres' | 'sqlserver' | 'mysql' | null,
  handOff: () => void,
): Promise<Connection | null> {
  const wire = await dbProposeString(text, engine);
  const p = normalizeProposal(wire);
  if (!p) {
    void settleProposal(wire.proposalId, null);
    throw new Error('The connection string did not give a connection this dialog can show.');
  }
  handOff();
  const saved = await openProposal(p);
  await settleProposal(p.proposalId, saved);
  return saved;
}

/** The candidate list is one dialog at a time; a list that arrives while one is open waits. */
let listQueue: Promise<void> = Promise.resolve();

/**
 * Opens the candidate list for a scan or `bb db import`, and settles every candidate by the time
 * it closes. A pick that is cancelled in the connection dialog stays pickable; only leaving the
 * list settles it as cancelled.
 */
export function showCandidateList(root: string | null, candidates: readonly NormalizedProposal[]): Promise<void> {
  const run = listQueue.then(async () => {
    try {
      await connectionsStore.load();
    } catch (e) {
      console.warn('loading the saved connections failed:', e);
    }
    await new RepoImportDialog().open(root, candidates, {
      saved: () => connectionsStore.list(),
      pick: openProposal,
      settle: (p, saved) => settleProposal(p.proposalId, saved),
    });
  });
  listQueue = run.catch(() => undefined);
  return run;
}

/**
 * Import from repo: scans `root` with the core holding each candidate's password, then lists them.
 * The scan's candidates never went through `handleProposals`, so an unshowable one is settled here.
 */
export async function importFromRepo(root: string): Promise<void> {
  const wire = await dbImportScan(root, true);
  const shown: NormalizedProposal[] = [];
  for (const w of wire) {
    const p = normalizeProposal(w);
    if (p) shown.push(p);
    else if (typeof w?.proposalId === 'string') void settleProposal(w.proposalId, null);
  }
  await showCandidateList(root, shown);
}

/**
 * Takes up proposals as the core sent them. A draft the dialog cannot show is cancelled at once,
 * so the core does not hold its password until the idle wipe.
 */
export function handleProposals(wire: readonly Proposal[], bulk: boolean): void {
  const fresh: NormalizedProposal[] = [];
  for (const w of wire) {
    const id = typeof w?.proposalId === 'string' ? w.proposalId : '';
    if (id && inFlight.has(id)) continue;
    const p = normalizeProposal(w);
    if (!p) {
      if (id) {
        inFlight.add(id);
        void settleProposal(id, null);
      }
      continue;
    }
    if (p.proposalId) inFlight.add(p.proposalId);
    fresh.push(p);
  }
  if (fresh.length === 0) return;
  if (bulk) {
    if (bulkHandler) {
      bulkHandler(fresh);
    } else {
      for (const p of fresh) void settleProposal(p.proposalId, null);
    }
    return;
  }
  for (const p of fresh) queue = queue.then(() => showProposal(p));
}

export function onProposalEvent(ev: ProposalEvent): void {
  handleProposals(ev.proposals, ev.bulk);
}

/** Picks up proposals a reloaded page missed; several at once are a scan's candidates. */
export async function handlePendingProposals(): Promise<void> {
  try {
    const pending = await dbProposalsPending();
    handleProposals(pending, pending.length > 1);
  } catch (e) {
    // Outside Tauri (plain `pnpm dev`) there is no core to ask.
    console.warn('pending proposals unavailable:', e);
  }
}
