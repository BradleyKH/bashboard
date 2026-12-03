import { item, separator, submenu, type MenuEntry } from './contextMenuModel';
import { isHtmlFile } from './browserPaneModel';
import { isSqliteFile } from './databaseDiscovery';
import type { FileEntry } from './filesModel';
import { openInFileManagerLabel, platformOs, primaryName } from './platform';

/** The shortcut hints beside Cut, Copy, Paste, and Delete; the Files list handles these keys itself. */
function clipKey(letter: string): string {
  return `${primaryName()}+${letter}`;
}

function deleteKey(): string {
  return platformOs() === 'macos' ? 'Cmd+Backspace' : 'Del';
}

export interface MoveTarget {
  label: string;
  path: string;
}

/** Each item reports the entries it acts on; the menu holds no app state. */
export interface FileRowMenuHandlers<T extends FileEntry = FileEntry> {
  openTerminalHere: (entry: T) => void;
  /** Opens a folder row in the OS file manager. */
  openInExplorer: (entry: T) => void;
  searchHere: (entry: T) => void;
  openInEditor: (entry: T) => void;
  /** Absent where the Local Browser is unavailable; the item is then left out. */
  openInLocalBrowser?: (entry: T) => void;
  /** Offered on SQLite files; absent leaves the item out. */
  openInDatabase?: (entry: T) => void;
  copyPath: (entries: T[]) => void;
  insertPath: (entries: T[]) => void;
  /** `toDir` is the chosen target's absolute folder; `files` are never folders. */
  moveTo: (files: T[], toDir: string) => void;
  rename: (entry: T) => void;
  pin: (entry: T) => void;
  cut: (entries: T[]) => void;
  copy: (entries: T[]) => void;
  /** Pastes the clipboard's files into a folder row. */
  pasteInto: (folder: T) => void;
  /** Sends the entries to the Recycle Bin. */
  delete: (entries: T[]) => void;
}

/**
 * A Files row's menu (docs/design/files.md section 4.12), from its ⋯ button or a right-click.
 * `selection` is what the menu acts on: the row, or every selected row when it is one of several,
 * which leaves only the items that take many paths. Move to moves the selection's files
 * (`fs_move` moves files) and appears only when there are files and targets. Paste appears on a
 * single folder row and pastes into that folder, as File Explorer's does.
 */
export function fileRowMenuItems<T extends FileEntry>(
  entry: T,
  selection: readonly T[],
  moveTargets: readonly MoveTarget[],
  handlers: FileRowMenuHandlers<T>,
): MenuEntry[] {
  const entries = selection.length > 0 ? [...selection] : [entry];
  const many = entries.length > 1;
  const files = entries.filter((e) => !e.isDir);
  const out: MenuEntry[] = [];
  if (!many) {
    if (entry.isDir) {
      out.push(
        item('Open terminal here', () => handlers.openTerminalHere(entry)),
        item(openInFileManagerLabel(), () => handlers.openInExplorer(entry)),
        item('Search in this folder', () => handlers.searchHere(entry)),
      );
    }
    out.push(item('Open in editor', () => handlers.openInEditor(entry)));
    const openLocal = handlers.openInLocalBrowser;
    if (openLocal && !entry.isDir && isHtmlFile(entry.name)) {
      out.push(item('Open in Local Browser', () => openLocal(entry)));
    }
    const openDb = handlers.openInDatabase;
    if (openDb && !entry.isDir && isSqliteFile(entry.name)) {
      out.push(item('Open in Database', () => openDb(entry)));
    }
    out.push(separator());
  }
  out.push(
    item('Cut', () => handlers.cut(entries), { hint: clipKey('X') }),
    item('Copy', () => handlers.copy(entries), { hint: clipKey('C') }),
  );
  if (!many && entry.isDir) out.push(item('Paste', () => handlers.pasteInto(entry)));
  out.push(
    separator(),
    item(many ? 'Copy paths' : 'Copy path', () => handlers.copyPath(entries)),
    item(many ? 'Insert paths' : 'Insert path', () => handlers.insertPath(entries)),
  );
  if (files.length > 0 && moveTargets.length > 0) {
    out.push(
      separator(),
      submenu(
        many ? `Move ${files.length === 1 ? '1 file' : `${files.length} files`} to` : 'Move to',
        moveTargets.map((t) => item(t.label, () => handlers.moveTo(files, t.path))),
      ),
    );
  }
  if (!many) {
    if (files.length === 0 || moveTargets.length === 0) out.push(separator());
    out.push(item('Rename', () => handlers.rename(entry)), item('Pin', () => handlers.pin(entry)));
  }
  out.push(separator(), item('Delete', () => handlers.delete(entries), { hint: deleteKey() }));
  return out;
}

export interface FolderMenuState {
  /** The current folder is pinned, so the pin item unpins. */
  pinned: boolean;
  /** The pane shows the Tree view, which checks the Tree view item. */
  tree: boolean;
}

export interface FolderMenuHandlers {
  openTerminalHere: () => void;
  openInExplorer: () => void;
  searchHere: () => void;
  copyPath: () => void;
  /** Pastes the clipboard's files into the current folder. */
  paste: () => void;
  /** Pins the current folder, or unpins it when pinned, as the breadcrumb's pin button does. */
  togglePin: () => void;
  /** Switches between the Folder and Tree views, as the breadcrumb's Options menu does. */
  toggleTree: () => void;
}

/** The Tree view toggle in the breadcrumb's Options menu, also ending the folder menu and a row's right-click menu. */
export function treeViewItem(tree: boolean, toggle: () => void): MenuEntry {
  return item('Tree view', toggle, { checked: tree });
}

/** The breadcrumb's and the empty list area's menu, acting on the current folder. */
export function folderMenuItems(state: FolderMenuState, handlers: FolderMenuHandlers): MenuEntry[] {
  return [
    item('Open terminal here', handlers.openTerminalHere),
    item(openInFileManagerLabel(), handlers.openInExplorer),
    item('Search in this folder', handlers.searchHere),
    separator(),
    item('Paste', handlers.paste, { hint: clipKey('V') }),
    item('Copy path', handlers.copyPath),
    separator(),
    item(state.pinned ? 'Unpin' : 'Pin', handlers.togglePin),
    separator(),
    treeViewItem(state.tree, handlers.toggleTree),
  ];
}

export interface FilePreviewMenuState {
  /** Text is selected inside the preview. */
  hasSelection: boolean;
  /** The previewed file, or null when nothing is previewed. */
  path: string | null;
  /** The preview has a find bar (a text preview); defaults to true. */
  canFind?: boolean;
}

export interface FilePreviewMenuHandlers {
  copy: () => void;
  find: () => void;
  openInEditor: (path: string) => void;
  copyPath: (path: string) => void;
}

/** The preview's menu outside the text editor; nothing when no file is previewed. */
export function filePreviewMenuItems(state: FilePreviewMenuState, handlers: FilePreviewMenuHandlers): MenuEntry[] {
  const path = state.path;
  if (path === null) return [];
  const out: MenuEntry[] = [];
  if (state.hasSelection) out.push(item('Copy', handlers.copy), separator());
  out.push(
    item('Find', handlers.find, { enabled: state.canFind !== false }),
    item('Open in editor', () => handlers.openInEditor(path)),
    separator(),
    item('Copy path', () => handlers.copyPath(path)),
  );
  return out;
}
