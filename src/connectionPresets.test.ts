import { describe, expect, it } from 'vitest';
import {
  REGION_PLACEHOLDER,
  TOKEN_PRESETS,
  hasPlaceholder,
  presetById,
  presetsForEngine,
} from './connectionPresets';
import { sqliteConnectionForPath, type Connection } from './connectionsModel';

function server(over: Partial<Connection>): Connection {
  return { ...sqliteConnectionForPath('x'), path: undefined, auth: 'tokenCommand', ...over };
}

describe('token presets', () => {
  it('offers each preset only to the engines it fits', () => {
    expect(presetsForEngine('sqlserver').map((p) => p.id)).toEqual(['azure-sql-entra']);
    expect(presetsForEngine('postgres').map((p) => p.id)).toEqual(['azure-postgres-entra', 'rds-iam']);
    expect(presetsForEngine('mysql').map((p) => p.id)).toEqual(['rds-iam']);
    expect(presetsForEngine('sqlite')).toEqual([]);
  });

  it('has unique ids and finds one by id', () => {
    expect(new Set(TOKEN_PRESETS.map((p) => p.id)).size).toBe(TOKEN_PRESETS.length);
    expect(presetById('rds-iam')?.label).toMatch(/RDS/);
    expect(presetById('nope')).toBeUndefined();
  });

  it('builds the Azure commands with the right resource', () => {
    const sql = presetById('azure-sql-entra')!.args(server({ engine: 'sqlserver' }));
    expect(sql).toEqual([
      'az', 'account', 'get-access-token', '--resource', 'https://database.windows.net/',
      '--query', 'accessToken', '-o', 'tsv',
    ]);
    const pg = presetById('azure-postgres-entra')!.args(server({ engine: 'postgres' }));
    expect(pg[pg.indexOf('--resource') + 1]).toBe('https://ossrdbms-aad.database.windows.net');
  });

  it('fills the RDS command from the connection and leaves the region to the user', () => {
    const args = presetById('rds-iam')!.args(
      server({ engine: 'postgres', host: 'db.abc.us-east-1.rds.amazonaws.com', port: 5433, user: 'app' }),
    );
    expect(args).toEqual([
      'aws', 'rds', 'generate-db-auth-token',
      '--hostname', 'db.abc.us-east-1.rds.amazonaws.com',
      '--port', '5433',
      '--username', 'app',
      '--region', REGION_PLACEHOLDER,
    ]);
    expect(hasPlaceholder(args)).toBe(true);
  });

  it('falls back to the default port and placeholders for blank fields', () => {
    const args = presetById('rds-iam')!.args(server({ engine: 'mysql', host: ' ' }));
    expect(args).toContain('3306');
    expect(args).toContain('<host>');
    expect(args).toContain('<user>');
  });

  it('notes the CA bundle RDS needs', () => {
    expect(presetById('rds-iam')!.note).toMatch(/tls\.caFile.*global-bundle\.pem/);
  });

  it('spots a leftover placeholder only as a whole argument', () => {
    expect(hasPlaceholder(['op', 'read', 'op://vault/db'])).toBe(false);
    expect(hasPlaceholder(['x', '<region>'])).toBe(true);
  });
});
