// The Database pane's Export menu (docs/design/database.md section 4.33): each format to the
// clipboard or to a file, read by the core from its kept copy of the run, so cut values export
// whole.

import { ConfirmDialog } from './confirmDialog';
import { openContextMenu } from './contextMenu';
import { heading, item, type MenuEntry } from './contextMenuModel';
import { copyText } from './copyText';
import { dbExport, type ExportFormat } from './databaseApi';
import { clipboardNeedsConfirm, EXPORT_FORMATS, formatLabel } from './databasePaneModel';
import { showToast } from './toast';

/** The result an export reads; `table` names the INSERT target (null for the core's default). */
export interface ExportSource {
  runId: string;
  resultIndex: number;
  rows: number;
  table: string | null;
}

function rowsText(n: number): string {
  return `${n.toLocaleString()} ${n === 1 ? 'row' : 'rows'}`;
}

/** Opens the menu under `anchor`; `source` is read when an item is chosen, so it reflects that moment. */
export function openExportMenu(anchor: HTMLElement, source: () => ExportSource | null): void {
  const entries: MenuEntry[] = [heading('Copy to clipboard')];
  for (const { format, label } of EXPORT_FORMATS) entries.push(item(label, () => void exportResult(source(), format, false)));
  entries.push(heading('Save to file'));
  for (const { format, label } of EXPORT_FORMATS) entries.push(item(`${label}…`, () => void exportResult(source(), format, true)));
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
