// The Database pane's Export menu (docs/design/database.md section 4.33): each format to the
// clipboard or to a file, read by the core from its kept copy of the run, so cut values export
// whole.

import { ConfirmDialog } from './confirmDialog';
import { openContextMenu } from './contextMenu';
import { heading, item, type MenuEntry } from './contextMenuModel';
import { copyText } from './copyText';
import { dbExport, dbExportAll, type ExportFormat } from './databaseApi';
import { clipboardNeedsConfirm, EXPORT_FORMATS, formatLabel } from './databasePaneModel';
import { showToast } from './toast';

/** The result an export reads; `table` names the INSERT target (null for the core's default). */
export interface ExportSource {
  runId: string;
  resultIndex: number;
  rows: number;
  table: string | null;
  /** The result's cursor is open and the core kept every row read, so Save all rows to file applies. */
  saveAll: boolean;
}

/** What the pane does around a Save all rows to file; `end` always runs. */
export interface ExportAllHooks {
  begin: (resultIndex: number) => void;
  progress: (rows: number) => void;
  /** `closed` is false only when the save dialog was cancelled, which leaves the cursor open. */
  end: (closed: boolean) => void;
}

function rowsText(n: number): string {
  return `${n.toLocaleString()} ${n === 1 ? 'row' : 'rows'}`;
}

/** Opens the menu under `anchor`; `source` is read when an item is chosen, so it reflects that moment. */
export function openExportMenu(anchor: HTMLElement, source: () => ExportSource | null, allHooks: ExportAllHooks): void {
  const entries: MenuEntry[] = [heading('Copy to clipboard')];
  for (const { format, label } of EXPORT_FORMATS) entries.push(item(label, () => void exportResult(source(), format, false)));
  entries.push(heading('Save to file'));
  for (const { format, label } of EXPORT_FORMATS) entries.push(item(`${label}…`, () => void exportResult(source(), format, true)));
  if (source()?.saveAll) {
    entries.push(heading('Save all rows to file'));
    for (const { format, label } of EXPORT_FORMATS) entries.push(item(`${label}…`, () => void exportAll(source(), format, allHooks)));
  }
  openContextMenu(entries, { anchorEl: anchor, align: 'right' }, { target: anchor });
}

export async function exportResult(source: ExportSource | null, format: ExportFormat, toFile: boolean): Promise<void> {
  if (!source) return;
  const label = formatLabel(format);
  if (clipboardNeedsConfirm(toFile, source.rows)) {
    const ok = await new ConfirmDialog().open({
      title: `Copy ${rowsText(source.rows)}?`,
      body: [`Copying ${rowsText(source.rows)} as ${label} puts a large block of text on the clipboard. Save to file keeps it out.`],
      confirmLabel: 'Copy',
    });
    if (!ok) return;
  }
  try {
    const out = await dbExport(source.runId, source.resultIndex, format, toFile, source.table);
    if (toFile) {
      if (out.path) showToast(`Saved ${rowsText(out.rows)} as ${label} to ${out.path}`);
    } else if (out.text !== null) {
      await copyText(out.text, `${rowsText(out.rows)} as ${label}`);
    }
  } catch (e) {
    showToast(`Could not export: ${e instanceof Error ? e.message : String(e)}`);
  }
}

/** Writes the kept rows, then the rest of the open cursor, to a file the core's save dialog picks. */
export async function exportAll(source: ExportSource | null, format: ExportFormat, hooks: ExportAllHooks): Promise<void> {
  if (!source?.saveAll) return;
  const label = formatLabel(format);
  hooks.begin(source.resultIndex);
  hooks.progress(source.rows);
  // A cancelled dialog leaves the cursor open, so only the other outcomes (saved, cancelled, failed) end the result.
  let closed = true;
  try {
    const out = await dbExportAll(source.runId, source.resultIndex, format, source.table, hooks.progress);
    if (out.cancelled) showToast('Export cancelled');
    else if (out.path) showToast(`Saved ${rowsText(out.rows)} as ${label} to ${out.path}`);
    else closed = false;
  } catch (e) {
    showToast(`Could not export: ${e instanceof Error ? e.message : String(e)}`);
  } finally {
    hooks.end(closed);
  }
}
