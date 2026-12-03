import type { FilesColumn, FilesView } from './filesTreeModel';

/** The view a new Files pane starts in: the one last picked in any pane (docs/design/files.md section 4.12). */
let current: FilesView = 'tree';
/** The row details a new Files pane hides, as last picked in any pane's Options menu. */
let hidden: readonly FilesColumn[] = [];
let listener: (() => void) | null = null;

export function filesView(): FilesView {
  return current;
}

/** Restores the view from workspace.json, before any pane is built. */
export function loadFilesView(view: FilesView): void {
  current = view;
}

export function setFilesView(view: FilesView): void {
  if (view === current) return;
  current = view;
  listener?.();
}

export function filesHiddenColumns(): readonly FilesColumn[] {
  return hidden;
}

/** Restores the hidden columns from workspace.json, before any pane is built. */
export function loadFilesHiddenColumns(columns: readonly FilesColumn[]): void {
  hidden = [...columns];
}

export function setFilesHiddenColumns(columns: readonly FilesColumn[]): void {
  if (columns.length === hidden.length && columns.every((c) => hidden.includes(c))) return;
  hidden = [...columns];
  listener?.();
}

/** One listener, the workspace saver. */
export function onFilesViewChange(fn: () => void): void {
  listener = fn;
}
