import { describe, expect, it } from 'vitest';
import { matchSaved, mergeForUpdate, normalizeDraft, normalizeProposal } from './connectionProposalModel';
import { parseConnections, type Connection } from './connectionsModel';

function saved(...raw: object[]): Connection[] {
  return parseConnections({ connections: raw }).connections;
}

describe('normalizeDraft', () => {
  it('fills the fields the core leaves out', () => {
    const c = normalizeDraft({ id: 'd1', name: 'api primary', engine: 'postgres', host: 'db.example.com', user: 'app' });
    expect(c).toMatchObject({
      id: 'd1',
      name: 'api primary',
      engine: 'postgres',
      port: 5432,
      auth: 'password',
      savePassword: false,
      readOnly: false,
      tag: 'none',
      tls: { mode: 'verify', trustServerCertificate: false },
    });
  });

  it('keeps what the core sent, including a prod read-only start', () => {
    const c = normalizeDraft({
      id: 'd2',
      name: 'x',
      engine: 'sqlserver',
      host: 'localhost',
      port: 1444,
      tag: 'prod',
      readOnly: true,
      tls: { mode: 'require', trustServerCertificate: true },
    });
    expect(c).toMatchObject({ port: 1444, tag: 'prod', readOnly: true, tls: { mode: 'require', trustServerCertificate: true } });
  });

  it('opens an unnamed draft with an empty name', () => {
    expect(normalizeDraft({ id: 'd3', engine: 'postgres', host: 'h' })?.name).toBe('');
    expect(normalizeDraft({ id: 'd3', name: '  ', engine: 'postgres', host: 'h' })?.name).toBe('');
  });

  it('gives a draft without an id one', () => {
    expect(normalizeDraft({ name: 'n', engine: 'postgres', host: 'h' })?.id).toBeTruthy();
  });

  it('reads a SQLite draft', () => {
    expect(normalizeDraft({ id: 'd4', name: 'n', engine: 'sqlite', path: 'C:\\a.db' })).toMatchObject({
      engine: 'sqlite',
      path: 'C:\\a.db',
      auth: 'none',
    });
  });

  it('rejects what the dialog cannot show', () => {
    expect(normalizeDraft(null)).toBeNull();
    expect(normalizeDraft([])).toBeNull();
    expect(normalizeDraft({ id: 'x', name: 'n', engine: 'postgres' })).toBeNull();
    expect(normalizeDraft({ id: 'x', name: 'n', engine: 'oracle', host: 'h' })).toBeNull();
  });
});

describe('normalizeProposal', () => {
  const draft = { id: 'd1', name: 'n', engine: 'postgres', host: 'h' };

  it('defaults the omitted flags', () => {
    expect(normalizeProposal({ proposalId: 'p1', draft })).toMatchObject({
      proposalId: 'p1',
      passwordFound: false,
      ignored: [],
      engineGuessed: false,
    });
  });

  it('carries the flags, ignored list, and source', () => {
    const p = normalizeProposal({
      proposalId: 'p1',
      draft,
      passwordFound: true,
      ignored: ['Pooling', 5, 'Timeout'],
      source: 'src/Api/appsettings.json',
      engineGuessed: true,
    });
    expect(p).toMatchObject({
      passwordFound: true,
      ignored: ['Pooling', 'Timeout'],
      source: 'src/Api/appsettings.json',
      engineGuessed: true,
    });
  });

  it('never carries a password field through', () => {
    const p = normalizeProposal({ proposalId: 'p1', draft: { ...draft, password: 'hunter2' }, password: 'hunter2' });
    expect(JSON.stringify(p)).not.toContain('hunter2');
  });

  it('allows an empty id and drops a proposal with no usable draft', () => {
    expect(normalizeProposal({ draft })?.proposalId).toBe('');
    expect(normalizeProposal({ proposalId: 'p', draft: { name: 'n' } })).toBeNull();
    expect(normalizeProposal(undefined)).toBeNull();
  });
});

describe('matchSaved', () => {
  const draft = normalizeDraft({
    id: 'new',
    name: 'n',
    engine: 'postgres',
    host: 'DB.Example.com',
    database: 'app',
    user: 'u',
  })!;
  const base = { name: 'A', engine: 'postgres', host: 'db.example.com', database: 'app', user: 'u' };

  it('matches on engine, host without case, port, database, and user', () => {
    expect(matchSaved(draft, saved({ id: 'a', ...base }), 'windows')?.id).toBe('a');
  });

  it('treats a missing port as the engine default', () => {
    expect(matchSaved(draft, saved({ id: 'a', ...base, port: 5432 }), 'windows')?.id).toBe('a');
  });

  it.each([
    ['engine', { engine: 'sqlserver' }],
    ['host', { host: 'other' }],
    ['port', { port: 5433 }],
    ['database', { database: 'other' }],
    ['user', { user: 'other' }],
  ])('does not match a different %s', (_, change) => {
    expect(matchSaved(draft, saved({ id: 'a', ...base, ...change }), 'windows')).toBeNull();
  });

  it('picks the first of several matches', () => {
    expect(matchSaved(draft, saved({ id: 'a', ...base }, { id: 'b', ...base }), 'windows')?.id).toBe('a');
  });

  it('matches SQLite by file, ignoring case and slashes on Windows only', () => {
    const lite = normalizeDraft({ id: 'n', name: 'n', engine: 'sqlite', path: 'C:/Data/App.db' })!;
    const list = saved({ id: 's', name: 'S', engine: 'sqlite', path: 'c:\\data\\app.db' });
    expect(matchSaved(lite, list, 'windows')?.id).toBe('s');
    expect(matchSaved(lite, list, 'linux')).toBeNull();
  });

  it('never matches a SQLite draft to a server connection', () => {
    const lite = normalizeDraft({ id: 'n', name: 'n', engine: 'sqlite', path: '/a.db' })!;
    expect(matchSaved(lite, saved({ id: 'a', name: 'A', engine: 'postgres', host: 'h' }), 'linux')).toBeNull();
  });
});

describe('mergeForUpdate', () => {
  const [existing] = saved({
    id: 'keep',
    name: 'Orders',
    engine: 'postgres',
    host: 'old.example.com',
    port: 5432,
    database: 'orders',
    user: 'app',
    savePassword: true,
    tag: 'dev',
    color: '#112233',
    readOnly: true,
    agentAccess: true,
  });

  it('keeps the saved identity and settings and takes the connection details from the draft', () => {
    const draft = normalizeDraft({
      id: 'draft',
      name: 'imported',
      engine: 'postgres',
      host: 'old.example.com',
      port: 6543,
      database: 'orders',
      user: 'app',
      tag: 'prod',
      tls: { mode: 'require', trustServerCertificate: true },
    }) as Connection;
    expect(mergeForUpdate(existing, draft)).toMatchObject({
      id: 'keep',
      name: 'Orders',
      tag: 'dev',
      color: '#112233',
      readOnly: true,
      agentAccess: true,
      savePassword: true,
      port: 6543,
      tls: { mode: 'require', trustServerCertificate: true },
    });
  });

  it('drops a detail the draft no longer has, and never grants agent access the saved one lacked', () => {
    const [plain] = saved({ id: 'p', name: 'P', engine: 'postgres', host: 'h', database: 'old', user: 'u' });
    const draft = normalizeDraft({ id: 'd', engine: 'postgres', host: 'h', user: 'u', agentAccess: true }) as Connection;
    const m = mergeForUpdate(plain, draft);
    expect(m.database).toBeUndefined();
    expect(m.agentAccess).toBeUndefined();
    expect(m.color).toBeUndefined();
  });
});
