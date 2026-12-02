import type { HookInstallPreview } from './hookInstall';
import { type DiffLine, diffLines } from './textDiffModel';

export type HookAction = 'install' | 'update';

/**
 * `update` when the agent's hook config already has every entry and install would only rewrite
 * existing entries or the outdated hook program, so the dialog and buttons say "Update" rather
 * than offering an install. Any event to add makes it an install.
 */
export function hookAction(
  preview: Pick<HookInstallPreview, 'additions' | 'updates' | 'scriptState'>,
): HookAction {
  if (Object.keys(preview.additions).length > 0) return 'install';
  const entriesOld = Object.keys(preview.updates).length > 0;
  return entriesOld || preview.scriptState === 'outdated' ? 'update' : 'install';
}

/** "Install" or "Update", for titles and buttons. */
export function hookActionVerb(action: HookAction): string {
  return action === 'update' ? 'Update' : 'Install';
}

/** The dialog's lead-in for the hook program's path, or null when install leaves it alone. */
export function scriptLineLabel(
  preview: Pick<HookInstallPreview, 'scriptState' | 'installedVersion' | 'bundledVersion'>,
): string | null {
  const to = preview.bundledVersion;
  const from = preview.installedVersion;
  switch (preview.scriptState) {
    case 'missing':
      return to == null ? 'Writes the hook program to' : `Writes the hook program (version ${to}) to`;
    case 'outdated':
      if (to == null) return 'Updates the hook program at';
      // No version means the program predates version markers, or is the old shell script.
      return from == null
        ? `Updates the hook program to version ${to} at`
        : `Updates the hook program from version ${from} to ${to} at`;
    case 'current':
    case 'newer':
      return null;
  }
}

/** One hook entry as it is and as install leaves it; an absent `previous` shows as all added. */
export function entryDiff(previous: unknown, next: unknown): DiffLine[] {
  const json = (v: unknown) => JSON.stringify(v, null, 2);
  return diffLines(previous === undefined ? '' : json(previous), json(next));
}

/** Keys whose change is the same, shown once under all their names. */
export interface EntryChange {
  keys: string[];
  lines: DiffLine[];
}

/**
 * `next`'s entries diffed against `previous`, with keys whose before and after match merged
 * into one change, since an update usually rewrites every event's handler the same way.
 */
export function entryChanges(next: Record<string, unknown>, previous: Record<string, unknown> = {}): EntryChange[] {
  const byChange = new Map<string, EntryChange>();
  for (const [key, value] of Object.entries(next)) {
    const before = key in previous ? previous[key] : undefined;
    const id = JSON.stringify([before ?? null, before === undefined, value]);
    const known = byChange.get(id);
    if (known) known.keys.push(key);
    else byChange.set(id, { keys: [key], lines: entryDiff(before, value) });
  }
  return [...byChange.values()];
}
