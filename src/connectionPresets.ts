// Token command presets for the connection dialog (docs/design/proposals/database-pane.md,
// "Token commands"). A preset fills the connection's argument list; the user can edit it after.
import { defaultPort, type Connection, type Engine } from './connectionsModel';

/** Left in an AWS command for the user to replace, since a connection record has no region. */
export const REGION_PLACEHOLDER = '<region>';

export interface TokenPreset {
  id: string;
  label: string;
  engines: readonly Engine[];
  /** The argument list (no shell) for `conn`, with `<host>`, `<user>`, or a region placeholder where the record has no value. */
  args(conn: Connection): string[];
  /** What else the connection needs to work with this preset. */
  note?: string;
}

export const TOKEN_PRESETS: readonly TokenPreset[] = [
  {
    id: 'azure-sql-entra',
    label: 'Azure SQL (Microsoft Entra)',
    engines: ['sqlserver'],
    args: () => [
      'az',
      'account',
      'get-access-token',
      '--resource',
      'https://database.windows.net/',
      '--query',
      'accessToken',
      '-o',
      'tsv',
    ],
  },
  {
    id: 'azure-postgres-entra',
    label: 'Azure Database for PostgreSQL (Microsoft Entra)',
    engines: ['postgres'],
    args: () => [
      'az',
      'account',
      'get-access-token',
      '--resource',
      'https://ossrdbms-aad.database.windows.net',
      '--query',
      'accessToken',
      '-o',
      'tsv',
    ],
    note: 'Set the user to your Entra sign-in name.',
  },
  {
    id: 'rds-iam',
    label: 'Amazon RDS IAM (PostgreSQL, MySQL)',
    engines: ['postgres', 'mysql'],
    args: (conn) => [
      'aws',
      'rds',
      'generate-db-auth-token',
      '--hostname',
      conn.host?.trim() || '<host>',
      '--port',
      String(conn.port ?? defaultPort(conn.engine) ?? '<port>'),
      '--username',
      conn.user?.trim() || '<user>',
      '--region',
      REGION_PLACEHOLDER,
    ],
    note: "Replace the region. RDS also needs TLS verify with tls.caFile pointing at Amazon's global-bundle.pem, since its CA is not in the OS store.",
  },
];

export function presetsForEngine(engine: Engine): TokenPreset[] {
  return TOKEN_PRESETS.filter((p) => p.engines.includes(engine));
}

export function presetById(id: string): TokenPreset | undefined {
  return TOKEN_PRESETS.find((p) => p.id === id);
}

/** Whether a command still carries a placeholder the user must replace before it can run. */
export function hasPlaceholder(args: readonly string[]): boolean {
  return args.some((a) => /^<[a-z]+>$/.test(a));
}
