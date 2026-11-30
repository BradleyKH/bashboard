import { describe, expect, it } from 'vitest';
import { normalizeProposal, type NormalizedProposal } from './connectionProposalModel';
import { parseConnections, type Connection } from './connectionsModel';
import {
  bannerDismissed,
  bannerText,
  candidateAction,
  candidateSummary,
  dismissBanner,
  emptyText,
  fingerprint,
  repoName,
  unsavedCandidates,
  type Dismissals,
} from './repoImportModel';

function saved(...raw: object[]): Connection[] {
  return parseConnections({ connections: raw }).connections;
}

function cand(name: string, over: Record<string, unknown> = {}, source = 'appsettings.json'): NormalizedProposal {
  const p = normalizeProposal({
    proposalId: '',
    draft: { id: `id-${name}`, name, engine: 'postgres', host: 'db.local', database: 'app', user: 'u', ...over },
    passwordFound: false,
    ignored: [],
    source,
    engineGuessed: false,
  });
  if (!p) throw new Error('fixture did not normalize');
  return p;
}

const SAVED = saved({ id: 's1', name: 'Mine', engine: 'postgres', host: 'DB.local', database: 'app', user: 'u' });

describe('unsavedCandidates', () => {
  it('drops a candidate a saved connection already covers', () => {
    const a = cand('api Default');
    const b = cand('api Other', { database: 'other' });
    expect(unsavedCandidates([a, b], SAVED)).toEqual([b]);
  });

  it('keeps everything when nothing is saved', () => {
    const a = cand('a');
    expect(unsavedCandidates([a], [])).toEqual([a]);
  });
});

describe('candidateAction', () => {
  it('is Update only when a saved connection matches', () => {
    expect(candidateAction(cand('a'), SAVED)).toBe('update');
    expect(candidateAction(cand('a', { database: 'x' }), SAVED)).toBe('add');
  });
});

describe('candidateSummary', () => {
  it('names the engine, target, database, and tag', () => {
    const s = candidateSummary(cand('api Default', { tag: 'dev', port: 5433 }, 'user secrets (api)'));
    expect(s).toEqual({ name: 'api Default', detail: 'PostgreSQL | db.local:5433 | app | dev', source: 'user secrets (api)' });
  });

  it('shows a SQLite file by its path', () => {
    const p = cand('lite', { engine: 'sqlite', host: undefined, database: undefined, user: undefined, path: 'C:\\a.db' });
    expect(candidateSummary(p).detail).toBe('SQLite | C:\\a.db');
  });
});

describe('fingerprint', () => {
  it('ignores order and values, and changes with a name or source', () => {
    const a = cand('a', {}, 'x.json');
    const b = cand('b', {}, 'y.json');
    expect(fingerprint([a, b])).toBe(fingerprint([b, a]));
    expect(fingerprint([a, cand('a', { host: 'other', password: 'secret' }, 'x.json'), b])).not.toBe(fingerprint([a, b]));
    expect(fingerprint([cand('a', { host: 'other' }, 'x.json')])).toBe(fingerprint([a]));
    expect(fingerprint([a])).not.toBe(fingerprint([cand('a', {}, 'z.json')]));
    expect(fingerprint([a])).not.toBe(fingerprint([cand('c', {}, 'x.json')]));
  });
});

describe('dismissals', () => {
  it('hides a banner per repo until the fingerprint changes', () => {
    const store: Dismissals = new Map();
    expect(bannerDismissed('C:\\r', 'f1', store)).toBe(false);
    dismissBanner('C:\\r', 'f1', store);
    expect(bannerDismissed('C:\\r', 'f1', store)).toBe(true);
    expect(bannerDismissed('C:\\r', 'f2', store)).toBe(false);
    expect(bannerDismissed('C:\\other', 'f1', store)).toBe(false);
  });
});

describe('text', () => {
  it('names the repo folder and agrees in number', () => {
    expect(repoName('C:\\src\\repos\\shop\\')).toBe('shop');
    expect(repoName('/home/u/shop')).toBe('shop');
    expect(bannerText(1, '/home/u/shop')).toBe("1 connection string in shop isn't saved.");
    expect(bannerText(3, '/home/u/shop')).toBe("3 connection strings in shop aren't saved.");
  });

  it('says where nothing was found', () => {
    expect(emptyText('/r')).toBe('No connection strings found in /r');
    expect(emptyText(null)).toBe('No connection strings found');
  });
});
