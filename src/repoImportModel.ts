// The pure half of Import from repo and the unsaved-connections banner (docs/design/proposals/
// database-pane.md, "Repo config discovery, later"): which scanned candidates the user has not
// saved, what a candidate's row says, and the per-repo dismissal of the banner. No DOM, no Tauri.
import type { NormalizedProposal } from './connectionProposalModel';
import { matchSaved } from './connectionProposalModel';
import type { Connection } from './connectionsModel';

/** The candidates no saved connection already covers. */
export function unsavedCandidates(
  candidates: readonly NormalizedProposal[],
  saved: readonly Connection[],
): NormalizedProposal[] {
  return candidates.filter((p) => matchSaved(p.draft, saved) === null);
}

/** Add for a new connection, Update when a saved one points at the same server or file. */
export function candidateAction(p: NormalizedProposal, saved: readonly Connection[]): 'add' | 'update' {
  return matchSaved(p.draft, saved) ? 'update' : 'add';
}

const ENGINE_LABELS: Record<Connection['engine'], string> = {
  postgres: 'PostgreSQL',
  sqlserver: 'SQL Server',
  sqlite: 'SQLite',
  mysql: 'MySQL',
};

/** What a candidate's row shows: the name, then the target, then where it was found. */
export function candidateSummary(p: NormalizedProposal): { name: string; detail: string; source: string } {
  const d = p.draft;
  const target = d.engine === 'sqlite' ? d.path : d.port !== undefined && d.host ? `${d.host}:${d.port}` : d.host;
  const parts = [ENGINE_LABELS[d.engine], target, d.database, d.tag !== 'none' ? d.tag : undefined];
  return {
    name: d.name || p.source || ENGINE_LABELS[d.engine],
    detail: parts.filter((s): s is string => !!s).join(' | '),
    source: p.source ?? '',
  };
}

/**
 * A fingerprint of a set of candidates from their names and sources only, never their values, so
 * a dismissed banner stays hidden until the set of unsaved candidates changes.
 */
export function fingerprint(candidates: readonly NormalizedProposal[]): string {
  return candidates
    .map((p) => `${p.draft.name}\u0000${p.source ?? ''}`)
    .sort()
    .join('\u0001');
}

/** The last folder of a path, for the banner's text. */
export function repoName(root: string): string {
  const trimmed = root.replace(/[\\/]+$/, '');
  const name = trimmed.slice(Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\')) + 1);
  return name || trimmed || root;
}

export function bannerText(count: number, root: string): string {
  const noun = count === 1 ? 'connection string' : 'connection strings';
  return `${count} ${noun} in ${repoName(root)} ${count === 1 ? "isn't" : "aren't"} saved.`;
}

export function emptyText(root: string | null): string {
  return root ? `No connection strings found in ${root}` : 'No connection strings found';
}

/** Per repo root, the fingerprint of the unsaved set the user dismissed. Lives for the app session. */
export type Dismissals = Map<string, string>;

const dismissals: Dismissals = new Map();

export function dismissBanner(root: string, prints: string, store: Dismissals = dismissals): void {
  store.set(root, prints);
}

export function bannerDismissed(root: string, prints: string, store: Dismissals = dismissals): boolean {
  return store.get(root) === prints;
}
