import './filesPane.css';
import { startSplitDrag } from './splitDrag';
import { attachContextMenu, closeContextMenu, isContextMenuOpenFor, openContextMenu } from './contextMenu';
import { separator, type MenuEntry } from './contextMenuModel';
import { copyPath, copyText } from './copyText';
import { copiedPathText } from './displayPath';
import { openInFileManagerLabel, platformOs } from './platform';
import { pathToFileUrl } from './localBrowserModel';
import { openInEditor } from './editors';
import { samePath } from './favorites';
import { currentCut, cutPasted, onCutChange, putFiles, readFiles } from './fileClipboard';
import { FilePreview } from './filePreview';
import { rangeError, type LineRange } from './lineRange';
import {
  filePreviewMenuItems,
  fileRowMenuItems,
  folderMenuItems,
  treeViewItem,
  type FileRowMenuHandlers,
  type MoveTarget,
} from './fileRowMenu';
import { FilesBreadcrumb } from './filesBreadcrumb';
import { FilesList } from './filesList';
import { FOLDER_ICON, openFolder } from './folderButton';
import {
  back,
  currentFolder,
  EMPTY_HISTORY,
  forward,
  nextSort,
  parentWithin,
  visit,
  type FileEntry,
  type FilesSort,
  type History,
} from './filesModel';
import {
  ancestorsOf,
  childKey,
  joinKey,
  FILES_COLUMNS,
  keyWithin,
  parentKey,
  selectionKey,
  type FileItem,
  type FilesColumn,
  type FilesView,
} from './filesTreeModel';
import { filesSortFor, setFilesSort } from './filesSortStore';
import { filesHiddenColumns, filesView, setFilesHiddenColumns, setFilesView } from './filesViewStore';
import { insertPathText, pinTarget, type SentSelection } from './filesRouting';
import { lookup, type Action, type Keymap } from './keymap';
import type { CellSize } from './layout';
import { toFontFamily } from './pane';
import { paneKindInfo } from './paneKinds';
import { pinStripButton } from './pinIcon';
import type { PaneView } from './paneView';
import { fsList, fsMove, fsPaste, fsRename, fsTrash, fsUnwatch, fsWatch, repoRoot } from './repoFiles';
import type { Settings } from './settings';
import { textFieldOwns } from './textPaneKeys';
import { textZoom } from './textZoomStore';
import { showToast } from './toast';

export interface FilesPaneOptions {
  host: HTMLElement;
  paneId: string;
  settings: Settings;
  folder: string;
  /** The entry to select: a name in `folder`, or an absolute path whose parent is `folder`. */
  selected?: string | null;
  /** The repo root, when the caller already knows it; otherwise resolved with `repoRoot`. */
  root?: string;
  /** Start with the preview filling the pane (a restored pane whose `selected` is a file). */
  expanded?: boolean;
  /** The list's order; defaults to the one last picked for `folder`, else newest modified first. */
  sort?: FilesSort;
  /** Folder or tree; defaults to the view last picked in any pane. */
  view?: FilesView;
  /** Row details the list hides; defaults to those last hidden in any pane. */
  hiddenColumns?: FilesColumn[];
  /** The tree's expanded folders, as keys below `folder`. */
  openFolders?: string[];
  keymap: () => Keymap;
  dispatch: (action: Action) => boolean;
  onFocus: () => void;
  /** The folder, selection, or root changed (title and saved state follow). */
  onChange: () => void;
  onOpenTerminalHere: (folder: string) => void;
  /** Search in this folder: a Search pane on the folder's repo, limited to the folder. */
  onSearchHere: (folder: string) => void;
  /** Insert path on rows: their absolute paths and this pane's root, to make them relative to. */
  onInsertPaths: (paths: string[], baseRoot: string) => void;
  /**
   * Send (docs/design/files.md section 4.35) from the preview; `baseRoot` is this pane's root, for
   * when the target terminal's folder is unknown.
   */
  onSend: (sel: SentSelection, baseRoot: string) => void;
  /**
   * A row drag began; the workspace runs the path drag. `move` is set when every dragged entry is
   * a file, so a folder drop can move them out of `folder` through `movePaths`.
   */
  onPathDragStart?: (paths: string[], e: PointerEvent, move?: { paneId: string; folder: string }) => void;
  onPin: (absolute: string, isDir: boolean) => void;
  /** Open a `file:///` URL in a Local Browser pane; absent where the Local Browser is unavailable. */
  onOpenLocal?: (url: string) => void;
  /** Open a SQLite file in a Database pane beside this one; absent leaves the row item out. */
  onOpenDatabase?: (path: string) => void;
  /** The breadcrumb's pin button on an already pinned folder; without it the button only pins. */
  onUnpin?: (absolute: string) => void;
  /** Absolute paths of the repo's pinned folders that exist. */
  getPinnedFolders: () => string[];
  /** The strip's pin button: the repo's file and folder pins, dropped from `anchor`, for the pane showing `folder`. */
  onOpenPinPicker?: (anchor: HTMLElement, folder: string) => void;
  onOpenInEditor?: (path: string) => void;
  /** The preview's editor closed with edits it could not save; the workspace keeps them. */
  onUnsavedEdits?: (path: string, text: string) => void;
}

function errorText(err: unknown): string {
  if (typeof err === 'string') return err;
  if (err instanceof Error) return err.message;
  return String(err);
}

function baseName(p: string): string {
  const parts = p.split(/[\\/]+/).filter((s) => s !== '');
  return parts.length > 0 ? parts[parts.length - 1] : p;
}

function itemCount(n: number): string {
  return n === 1 ? '1 item' : `${n} items`;
}

/** A folder's files beside a preview of the selected one (docs/design/files.md section 4.12). */
export class FilesPane implements PaneView {
  readonly kind = 'files' as const;
  readonly paneId: string;
  /** Open in File Explorer, Search in this folder, and Open terminal here, for the title strip. */
  readonly stripActions: HTMLElement;
  private readonly opts: FilesPaneOptions;
  private readonly host: HTMLElement;
  private readonly body: HTMLElement;
  private readonly left: HTMLElement;
  private readonly divider: HTMLElement;
  private readonly right: HTMLElement;
  private readonly notice: HTMLElement;
  private readonly crumb: FilesBreadcrumb;
  private readonly list: FilesList;
  private readonly preview: FilePreview;
  private settings: Settings;
  private rootPath: string;
  private currentPath: string;
  /** The cursor's key below the folder shown (`filesTreeModel.ts`). */
  private selectedKey: string | null;
  /** The range `showFile` asks the next selection of `path` to mark. */
  private pendingRange: { path: string; range: LineRange } | null = null;
  private selectedModified: number | null = null;
  private history: History = EMPTY_HISTORY;
  private sort: FilesSort;
  private view: FilesView;
  private hiddenColumns: FilesColumn[];
  private split = 0.4;
  /** The preview fills the pane, with the list, breadcrumb, and divider hidden. */
  private previewExpanded = false;
  /**
   * A followed markdown link replaces the focused view, dropping focus to the page; the next
   * shown preview takes it back so Esc still reaches the pane.
   */
  private refocusPreview = false;
  /** Watch ids by folder key: '' for the folder shown, and each expanded tree folder. */
  private readonly watches = new Map<string, number>();
  /** Bumped on every folder change, so late listings and watch ids for an old folder are dropped. */
  private generation = 0;
  private disposed = false;
  private readonly listeners: Array<() => void> = [];

  constructor(opts: FilesPaneOptions) {
    this.opts = opts;
    this.host = opts.host;
    this.paneId = opts.paneId;
    this.settings = opts.settings;
    this.rootPath = opts.root ?? opts.folder;
    this.currentPath = opts.folder;
    this.selectedKey = selectionKey(opts.folder, opts.selected);
    this.sort = opts.sort ?? filesSortFor(opts.folder);
    this.view = opts.view ?? filesView();
    this.hiddenColumns = [...(opts.hiddenColumns ?? filesHiddenColumns())];
    this.stripActions = this.buildStripActions();

    this.host.style.display = 'flex';
    this.host.style.flexDirection = 'column';
    this.body = document.createElement('div');
    this.body.className = 'pane-body files-body';
    this.body.tabIndex = -1;

    this.left = document.createElement('div');
    this.left.className = 'files-left';
    this.crumb = new FilesBreadcrumb({
      onBack: () => this.goBack(),
      onForward: () => this.goForward(),
      onNavigate: (folder) => void this.navigate(folder, null, true),
      onSort: (key) => this.setSort(nextSort(this.sort, key)),
      onToggleView: () => this.toggleView(),
      onToggleColumn: (column) => this.toggleColumn(column),
      zoom: textZoom('filesList'),
      onZoom: (zoom) => this.left.style.setProperty('--files-zoom', String(zoom)),
      zoomWheelTarget: this.left,
      onTogglePin: () => this.togglePin(),
      folderMenu: () => this.folderMenu(),
    });
    this.list = new FilesList({
      onSelect: (entry) => this.selectEntry(entry),
      onActivate: (entry) => this.activate(entry),
      onToggle: (entry, open) => void this.toggleFolder(entry, open),
      onUp: () => this.goUp(),
      onMenu: (entry, selection, anchor) => {
        if (isContextMenuOpenFor(anchor)) closeContextMenu();
        else {
          const target = anchor.closest<HTMLElement>('.file-row');
          openContextMenu(this.rowMenu(entry, selection), { anchorEl: anchor, align: 'right' }, { target });
        }
      },
      // The right-click menu, unlike the row's menu button, also switches the view.
      rowMenu: (entry, selection) => [
        ...this.rowMenu(entry, selection),
        separator(),
        treeViewItem(this.view === 'tree', () => this.toggleView()),
      ],
      folderMenu: () => this.folderMenu(),
      onDragStart: (entries, e) => this.startRowDrag(entries, e),
      onRename: (entry, newName) => this.renameEntry(entry, newName),
      onCut: (entries) => void putFiles(this.pathsOf(entries), true),
      onCopy: (entries) => void putFiles(this.pathsOf(entries), false),
      onPaste: () => void this.pasteInto(this.pasteFolder()),
      onDelete: (entries) => void this.deletePaths(this.pathsOf(entries)),
      isCut: (entry) => {
        const path = joinKey(this.currentPath, entry.key);
        return currentCut().some((p) => samePath(p, path));
      },
    });
    this.list.setSort(this.sort);
    this.list.setView(this.view);
    this.list.setHiddenColumns(this.hiddenColumns);
    this.notice = document.createElement('div');
    this.notice.className = 'files-notice';
    this.notice.hidden = true;
    this.left.append(this.crumb.el, this.list.el, this.notice);

    this.divider = document.createElement('div');
    this.divider.className = 'files-divider';
    this.right = document.createElement('div');
    this.right.className = 'files-right';
    this.preview = new FilePreview({
      host: this.right,
      settings: opts.settings,
      keymap: opts.keymap,
      dispatch: opts.dispatch,
      onOpenFile: (path) => {
        const t = pinTarget(this.rootPath, path, false);
        this.refocusPreview = this.hasFocus();
        void this.showFolder(t.folder, t.select);
      },
      onOpenInEditor: (path) => this.openInEditor(path),
      onSaveFailed: (failed) => this.host.classList.toggle('save-failed', failed),
      onUnsavedEdits: (path, text) => this.opts.onUnsavedEdits?.(path, text),
      onToggleExpand: () => (this.previewExpanded ? this.showList(true) : this.setPreviewExpanded(true)),
      onSend: (sel) => this.opts.onSend(sel, this.rootPath),
      onShown: (expandable) => {
        const refocus = this.refocusPreview && document.activeElement === document.body;
        this.refocusPreview = false;
        if (!expandable && this.previewExpanded) this.showList(this.hasFocus() || refocus);
        else if (refocus) this.preview.focus();
      },
    });

    this.body.append(this.left, this.divider, this.right);
    this.host.appendChild(this.body);
    this.setPreviewShown(this.selectedKey !== null);
    this.applySplit();
    // Restored expanded before the first listing, so the list does not flash; the navigation
    // rules show it again if the file is missing or not previewable.
    if (opts.expanded && this.selectedKey !== null) {
      this.previewExpanded = true;
      this.body.classList.add('preview-expanded');
      this.preview.setExpanded(true);
    }

    this.listeners.push(attachContextMenu(this.preview.el, () => ({ entries: this.previewMenu() })));
    this.listeners.push(onCutChange(() => this.list.repaint()));
    this.listen(this.host, 'focusin', () => opts.onFocus());
    this.listen(this.host, 'keydown', (e) => this.onKeyDown(e as KeyboardEvent));
    this.listen(this.divider, 'pointerdown', (e) =>
      startSplitDrag(e as PointerEvent, this.divider, this.body, (f) => {
        this.split = f;
        this.applySplit();
      }),
    );
    // Mouse back and forward buttons; WebView2 would otherwise navigate the page.
    for (const type of ['mousedown', 'auxclick']) {
      this.listen(this.host, type, (e) => {
        const b = (e as MouseEvent).button;
        if (b === 3 || b === 4) e.preventDefault();
      });
    }
    this.listen(this.host, 'mouseup', (e) => {
      const m = e as MouseEvent;
      if (m.button !== 3 && m.button !== 4) return;
      m.preventDefault();
      if (m.button === 3) this.goBack();
      else this.goForward();
    });

    if (opts.root === undefined) void this.resolveRoot(opts.folder);
    void this.navigate(opts.folder, opts.selected ?? null, true, opts.openFolders ?? []);
  }

  /** The folder shown (a saved folder that no longer exists stays here). */
  get folder(): string {
    return this.currentPath;
  }

  root(): string {
    return this.rootPath;
  }

  /** The folder's name, for the title strip. */
  title(): string {
    return baseName(this.currentPath);
  }

  /**
   * The `files` saved-pane fields; `selected` is the selected entry's key below `folder`,
   * `expanded` whether the preview fills the pane, and `openFolders` the tree's expanded folders.
   */
  saved(): {
    folder: string;
    selected: string | null;
    root: string;
    expanded: boolean;
    sort: FilesSort;
    view: FilesView;
    hiddenColumns?: FilesColumn[];
    openFolders?: string[];
  } {
    const open = this.view === 'tree' ? this.list.openKeys() : [];
    return {
      folder: this.currentPath,
      selected: this.selectedKey,
      root: this.rootPath,
      expanded: this.previewExpanded,
      sort: this.sort,
      view: this.view,
      ...(this.hiddenColumns.length > 0 && { hiddenColumns: [...this.hiddenColumns] }),
      ...(open.length > 0 && { openFolders: open }),
    };
  }

  /** Shows or hides a row detail; the next new pane starts with the same ones hidden. */
  private toggleColumn(column: FilesColumn): void {
    const hidden = this.hiddenColumns.includes(column);
    this.hiddenColumns = FILES_COLUMNS.filter((c) => (c === column ? !hidden : this.hiddenColumns.includes(c)));
    setFilesHiddenColumns(this.hiddenColumns);
    this.list.setHiddenColumns(this.hiddenColumns);
    this.renderCrumb();
    this.opts.onChange();
  }

  /** Switches between the Folder and Tree views; the next new pane starts in the one picked. */
  toggleView(): void {
    const view: FilesView = this.view === 'tree' ? 'folder' : 'tree';
    setFilesView(view);
    const cursor = this.selectedKey;
    this.view = view;
    for (const key of [...this.watches.keys()]) if (key !== '') this.unwatchKey(key);
    // The Folder view shows the folder holding the cursor's row, so the preview stays.
    if (view === 'folder' && cursor !== null && parentKey(cursor) !== '') {
      const focused = this.hasFocus();
      this.list.setView(view);
      this.renderCrumb();
      void this.navigate(joinKey(this.currentPath, parentKey(cursor)), joinKey(this.currentPath, cursor), true).then(() => {
        if (focused && !this.previewExpanded) this.list.focus();
      });
      return;
    }
    this.list.setView(view);
    this.renderCrumb();
    this.opts.onChange();
  }

  /** Sorts the list; the next new pane on this folder starts at the same sort. */
  private setSort(sort: FilesSort): void {
    this.sort = sort;
    setFilesSort(this.currentPath, sort);
    this.list.setSort(sort);
    this.renderCrumb();
    this.opts.onChange();
  }

  private buildStripActions(): HTMLElement {
    const el = document.createElement('div');
    const button = (label: string, title: string, run: () => void, symbol = false): HTMLButtonElement => {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = symbol ? 'strip-action strip-action-symbol' : 'strip-action';
      b.textContent = label;
      b.title = title;
      b.addEventListener('click', (e) => {
        e.stopPropagation();
        run();
      });
      return b;
    };
    if (this.opts.onOpenPinPicker) {
      const open = this.opts.onOpenPinPicker;
      el.append(pinStripButton('Pins: open a pinned file or folder, or pin this folder', (b) => open(b, this.currentPath)));
    }
    el.append(
      button(FOLDER_ICON, openInFileManagerLabel(), () => openFolder(this.explorerFolder()), true),
      // The Search pane's own icon, so the button reads as opening one.
      button(paneKindInfo('search').icon, 'Search in this folder', () => this.opts.onSearchHere(this.currentPath)),
      button('>_', 'Open terminal here', () => this.opts.onOpenTerminalHere(this.currentPath)),
    );
    return el;
  }

  /**
   * Selects the file at the absolute `path`, in the folder shown when it sits below it and in
   * its own folder otherwise, and marks `range` (1-based, inclusive) in its preview. A range
   * past the end of the file clamps; one that ends before it starts throws, for the caller to
   * report. Re-reveals the range when the file is already the one selected. Resolves false when
   * a range was asked for and the file is not in the listing when it loads.
   */
  async showFile(path: string, range: LineRange | null): Promise<boolean> {
    const bad = range === null ? null : rangeError(range);
    if (bad !== null) throw new Error(bad);
    const key = keyWithin(this.currentPath, path);
    // The Folder view lists one level, so a file in a subfolder needs that subfolder shown.
    const listed = key !== null && key !== '' && (this.view === 'tree' || !key.includes('/'));
    const folder = listed ? this.currentPath : parentWithin(this.rootPath, path);
    if (folder === null) return false;
    this.pendingRange = range === null ? null : { path, range };
    const gen = this.generation;
    try {
      await this.showFolder(folder, path);
      // `selectEntry` takes the range when it selects the file, so one left over was never shown,
      // unless a later navigation (more than this call's own one) cut the listing short.
      const superseded = this.generation > gen + 1;
      return range === null || this.pendingRange === null || superseded;
    } finally {
      // A file that is not in the listing never reaches `selectEntry` to take it.
      this.pendingRange = null;
    }
  }

  /** The range `showFile` left for `path`, taken once so a later selection does not reuse it. */
  private takeRange(path: string): LineRange | null {
    const pending = this.pendingRange;
    if (pending === null || !samePath(pending.path, path)) return null;
    this.pendingRange = null;
    return pending.range;
  }

  /**
   * Shows a folder, recording it in history. `select` is an entry name in that folder, or an
   * absolute path whose parent is the folder; anything else selects nothing.
   */
  async showFolder(folder: string, select?: string | null): Promise<void> {
    const name = selectionKey(folder, select);
    // Showing a folder brings the list back; selecting a file keeps the preview expanded.
    if (this.previewExpanded && name === null) this.showList(this.hasFocus());
    // The Folder view reuses the listing of the folder shown; the tree, of anything below it.
    const at = keyWithin(this.currentPath, folder);
    if (at !== null && (at === '' || this.view === 'tree') && this.notice.hidden && this.list.isListed('')) {
      const key = name === null ? (at === '' ? null : at) : childKey(at, name);
      if (key === null) return;
      const gen = this.generation;
      const before = this.list.openKeys().length;
      // A folder shown with nothing named in it opens too, not just its ancestors.
      const open = name === null ? [...ancestorsOf(key), key] : ancestorsOf(key);
      for (const k of open) if (!(await this.expandKey(k, gen))) break;
      if (gen !== this.generation) return;
      const entry = this.list.item(key);
      if (entry) {
        this.list.select(key);
        this.selectEntry(entry);
        if (this.list.openKeys().length !== before) this.opts.onChange();
        return;
      }
    }
    await this.navigate(folder, select ?? null, true);
  }

  /**
   * The folder a dragged file would move into at `el`: a folder row, a breadcrumb segment, or
   * elsewhere in the list for the folder shown. Null outside those, or while the preview fills
   * the pane.
   */
  moveTargetAt(el: Element): { folder: string; el: HTMLElement } | null {
    if (this.previewExpanded || !this.notice.hidden) return null;
    const seg = el.closest<HTMLElement>('.files-crumb-seg');
    if (seg?.dataset.path && this.crumb.el.contains(seg)) return { folder: seg.dataset.path, el: seg };
    const rows = this.list.el.querySelector<HTMLElement>('.files-list-rows');
    if (!rows?.contains(el)) return null;
    const dir = el.closest<HTMLElement>('.file-row.dir');
    if (dir?.dataset.key) return { folder: joinKey(this.currentPath, dir.dataset.key), el: dir };
    return { folder: this.currentPath, el: rows };
  }

  /** Moves files into `toDir`, one at a time, toasting any that fail, then re-lists. */
  async movePaths(paths: string[], toDir: string): Promise<void> {
    // The preview's unsaved text goes to the file before it moves.
    const previewed = this.preview.path;
    if (previewed !== null && paths.some((p) => samePath(p, previewed)) && !(await this.savedBefore('nothing was moved'))) return;
    const failed: string[] = [];
    for (const p of paths) {
      try {
        await fsMove(p, toDir);
      } catch (e) {
        failed.push(`${baseName(p)}: ${errorText(e)}`);
      }
    }
    if (failed.length === 1) showToast(`Could not move ${failed[0]}`);
    else if (failed.length > 1) showToast(`Could not move ${failed.length} files; ${failed[0]}`);
    // The folder watch re-lists too; this makes the rows disappear without waiting for it.
    if (!this.disposed) await this.relistAll(this.generation);
  }

  private pathsOf(entries: readonly FileItem[]): string[] {
    return entries.map((e) => joinKey(this.currentPath, e.key));
  }

  /** What the title strip's file manager button opens: the tree's selected folder, or the folder holding its selected file, else the folder shown. */
  private explorerFolder(): string {
    const cursor = this.view === 'tree' ? this.list.selected() : null;
    if (!cursor) return this.currentPath;
    return joinKey(this.currentPath, cursor.isDir ? cursor.key : parentKey(cursor.key));
  }

  /** Where Ctrl+V pastes: the folder holding the cursor's row in the tree, else the folder shown. */
  private pasteFolder(): string {
    const cursor = this.view === 'tree' ? this.list.selected() : null;
    return cursor ? joinKey(this.currentPath, parentKey(cursor.key)) : this.currentPath;
  }

  /**
   * Pastes the clipboard's files into `toDir`, moving them when they were cut, toasting any that
   * fail. What lands in the folder shown is selected.
   */
  private async pasteInto(toDir: string): Promise<void> {
    const files = await readFiles();
    if (files === null) {
      showToast('The clipboard holds no files');
      return;
    }
    const { paths, move } = files;
    const previewed = this.preview.path;
    if (move && previewed !== null && paths.some((p) => samePath(p, previewed)) && !(await this.savedBefore('nothing was moved'))) return;
    // Only a paste that takes a while says so, as a large folder copy can.
    const progress: { dismiss?: () => void } = {};
    const slow = window.setTimeout(() => {
      progress.dismiss = showToast(`${move ? 'Moving' : 'Copying'} ${itemCount(paths.length)}…`, 10 * 60 * 1000);
    }, 500);
    let report;
    try {
      report = await fsPaste(paths, toDir, move);
    } catch (e) {
      showToast(`Could not paste: ${errorText(e)}`);
      return;
    } finally {
      window.clearTimeout(slow);
      progress.dismiss?.();
    }
    // A partly failed cut stays on the clipboard, so the rest can be pasted again.
    if (move && report.failed.length === 0) cutPasted();
    const verb = move ? 'move' : 'paste';
    if (report.failed.length === 1) showToast(`Could not ${verb} ${report.failed[0]}`);
    else if (report.failed.length > 1) showToast(`Could not ${verb} ${report.failed.length} items; ${report.failed[0]}`);
    const key = keyWithin(this.currentPath, toDir);
    if (this.disposed || key === null || !this.list.isListed(key)) return;
    const gen = this.generation;
    await this.relistKey(key, gen);
    if (gen === this.generation) this.list.selectKeys(report.pasted.map((p) => childKey(key, baseName(p))));
  }

  /** Sends entries to the Recycle Bin, toasting a failure, then re-lists. */
  private async deletePaths(paths: string[]): Promise<void> {
    const previewed = this.preview.path;
    // Unsaved edits are saved first, so restoring the file from the bin brings them back.
    if (previewed !== null && paths.some((p) => samePath(p, previewed)) && !(await this.savedBefore('nothing was deleted'))) return;
    try {
      await fsTrash(paths);
    } catch (e) {
      showToast(`Could not delete: ${errorText(e)}`);
    }
    if (!this.disposed) await this.relistAll(this.generation);
  }

  /** Renames an entry of the folder shown, toasting a failure, then re-lists. */
  private async renameEntry(entry: FileItem, newName: string): Promise<boolean> {
    const path = joinKey(this.currentPath, entry.key);
    // The preview's unsaved text goes to the file before its name changes.
    if (this.preview.path !== null && samePath(path, this.preview.path) && !(await this.savedBefore('it was not renamed'))) return false;
    try {
      await fsRename(path, newName);
    } catch (e) {
      showToast(`Could not rename ${entry.name}: ${errorText(e)}`);
      return false;
    }
    if (!this.disposed) await this.relistKey(parentKey(entry.key), this.generation);
    return true;
  }

  /** The repo's pins changed; refreshes the breadcrumb's pin button. */
  pinsChanged(): void {
    this.renderCrumb();
  }

  /**
   * Saves the preview's edits before its file moves or is renamed; false, with a toast, when
   * they could not be saved, since the editor would go on saving to the old path.
   */
  private async savedBefore(outcome: string): Promise<boolean> {
    await this.flush();
    if (!this.preview.unsaved) return true;
    const name = baseName(this.preview.path ?? '');
    showToast(`Could not save ${name}, so ${outcome}`);
    return false;
  }

  /** Saves pending editor text. */
  async flush(): Promise<void> {
    try {
      await this.preview.flush();
    } catch (e) {
      showToast(`Could not save the file: ${errorText(e)}`);
    }
  }

  focus(): void {
    if (!this.notice.hidden) this.body.focus();
    else if (this.previewExpanded) this.preview.focus();
    else this.list.focus();
  }

  setExpanded(_expanded: boolean): void {}

  applySettings(settings: Settings): void {
    this.settings = settings;
    this.preview.applySettings(settings);
  }

  cellSize(): CellSize {
    const probe = document.createElement('span');
    probe.textContent = 'M'.repeat(10);
    probe.style.cssText = 'position: absolute; visibility: hidden; white-space: pre;';
    probe.style.fontFamily = toFontFamily(this.settings.font.family);
    probe.style.fontSize = `${this.settings.font.size}px`;
    this.body.appendChild(probe);
    const width = probe.getBoundingClientRect().width / 10;
    const probeHeight = probe.getBoundingClientRect().height;
    probe.remove();
    const row = this.list.el.querySelector<HTMLElement>('.file-row');
    const height = row?.offsetHeight || probeHeight || this.settings.font.size * 1.2;
    const rows = this.list.el.querySelector<HTMLElement>('.files-list-rows');
    // The rows have no height while the list is hidden behind an expanded preview.
    const inner = this.previewExpanded ? this.body.clientHeight : (rows?.clientHeight ?? this.body.clientHeight);
    return {
      width,
      height,
      // Everything outside the list's rows: borders, title strip, breadcrumb, filter.
      padX: Math.max(0, this.host.offsetWidth - this.body.clientWidth) + 1,
      padY: Math.max(0, this.host.offsetHeight - inner) + 1,
    };
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.generation++;
    this.unwatchAll();
    this.preview.dispose();
    for (const off of this.listeners) off();
    this.listeners.length = 0;
    this.body.remove();
  }

  private async resolveRoot(folder: string): Promise<void> {
    try {
      const info = await repoRoot(folder);
      if (this.disposed) return;
      this.rootPath = info.root;
      this.renderCrumb();
      this.opts.onChange();
    } catch {
      // A folder that cannot be resolved stays its own root.
    }
  }

  /**
   * Shows `folder` as the top of the list. `open` are tree folders to expand, as keys below it;
   * the tree also expands down to a nested `select`.
   */
  private async navigate(folder: string, select: string | null, record: boolean, open: readonly string[] = []): Promise<void> {
    const gen = ++this.generation;
    const focused = this.hasFocus();
    this.unwatchAll();
    const changed = !samePath(folder, this.currentPath);
    this.currentPath = folder;
    if (record) this.history = visit(this.history, folder);
    this.selectedKey = selectionKey(folder, select);
    this.selectedModified = null;
    this.list.setFolder();
    this.renderCrumb();
    if (changed) this.opts.onChange();
    // A named selection keeps the preview's space while the listing loads, so it does not flash.
    this.setPreviewShown(this.selectedKey !== null);
    // A preview already on the selected file stays, as when the Folder view takes over from the tree.
    const target = this.selectedKey === null ? null : joinKey(folder, this.selectedKey);
    if (target === null || this.preview.path === null || !samePath(target, this.preview.path)) {
      await this.preview.show(null);
      if (gen !== this.generation) return;
    }

    let entries: FileEntry[];
    try {
      entries = await fsList(folder);
    } catch (e) {
      if (gen !== this.generation) return;
      this.showNotice(folder, e);
      return;
    }
    if (gen !== this.generation) return;
    this.hideNotice();
    this.list.setEntries(entries);
    this.watchKey('', gen);
    if (this.view === 'tree') {
      const want = [...open, ...(this.selectedKey === null ? [] : ancestorsOf(this.selectedKey))];
      const ordered = [...new Set(want)].sort((a, b) => a.split('/').length - b.split('/').length);
      for (const key of ordered) {
        await this.expandKey(key, gen);
        if (gen !== this.generation) return;
      }
    }

    const entry = this.selectedKey === null ? null : this.list.item(this.selectedKey);
    if (this.previewExpanded && (!entry || entry.isDir)) {
      // Clearing the preview dropped its focus to the page; take it back unless it moved on.
      this.showList(this.hasFocus() || (focused && document.activeElement === document.body));
    }
    if (entry) {
      this.list.select(entry.key);
      this.selectEntry(entry);
    } else {
      this.setPreviewShown(false);
      if (this.preview.path !== null) void this.preview.show(null);
      if (this.selectedKey !== null) {
        this.selectedKey = null;
        this.opts.onChange();
      }
    }
  }

  /**
   * Lists a tree folder, expands it, and watches it; true when it is open. Its parent must be
   * listed and open, which callers ensure by expanding from the outside in.
   */
  private async expandKey(key: string, gen = this.generation): Promise<boolean> {
    if (this.list.openKeys().includes(key)) return true;
    if (this.view !== 'tree' || !this.list.isListed(parentKey(key))) return false;
    let entries: FileEntry[];
    try {
      entries = await fsList(joinKey(this.currentPath, key));
    } catch {
      return false;
    }
    if (gen !== this.generation || this.disposed || this.view !== 'tree') return false;
    this.list.setChildren(key, entries);
    this.list.expand(key);
    if (!this.list.openKeys().includes(key)) return false;
    this.watchKey(key, gen);
    return true;
  }

  /** A tree folder's chevron, Right, Left, Enter, or double click. */
  private async toggleFolder(entry: FileItem, open: boolean): Promise<void> {
    if (open) {
      if (await this.expandKey(entry.key)) this.opts.onChange();
      return;
    }
    for (const key of this.list.collapse(entry.key)) this.unwatchKey(key);
    this.opts.onChange();
  }

  private watchKey(key: string, gen: number): void {
    fsWatch(joinKey(this.currentPath, key), () => void this.relistKey(key, gen)).then(
      (id) => {
        const wanted = key === '' || this.list.openKeys().includes(key);
        if (gen === this.generation && !this.disposed && wanted && !this.watches.has(key)) this.watches.set(key, id);
        else void fsUnwatch(id).catch(() => {});
      },
      () => {},
    );
  }

  private unwatchKey(key: string): void {
    const id = this.watches.get(key);
    if (id === undefined) return;
    this.watches.delete(key);
    void fsUnwatch(id).catch(() => {});
  }

  private unwatchAll(): void {
    for (const key of [...this.watches.keys()]) this.unwatchKey(key);
  }

  /** Re-lists the folder shown and every expanded folder; after a change this pane made. */
  private async relistAll(gen: number): Promise<void> {
    await this.relistKey('', gen);
    for (const key of this.list.openKeys()) {
      if (gen !== this.generation) return;
      await this.relistKey(key, gen);
    }
  }

  /** Re-lists one listed folder ('' being the folder shown), as its watch or a change asks. */
  private async relistKey(key: string, gen: number): Promise<void> {
    if (key !== '' && !this.list.isListed(key)) return;
    let entries: FileEntry[];
    try {
      entries = await fsList(joinKey(this.currentPath, key));
    } catch (e) {
      if (gen !== this.generation) return;
      if (key === '') {
        this.unwatchAll();
        this.showNotice(this.currentPath, e);
      } else {
        const folder = this.list.item(key);
        if (folder) await this.toggleFolder(folder, false);
      }
      return;
    }
    if (gen !== this.generation || (key !== '' && !this.list.isListed(key))) return;
    if (key === '') this.list.setEntries(entries);
    else this.list.setChildren(key, entries);
    // Folders that vanished closed with their parent's listing.
    const open = new Set(this.list.openKeys());
    for (const k of [...this.watches.keys()]) if (k !== '' && !open.has(k)) this.unwatchKey(k);
    this.checkSelected();
  }

  /** After a listing: a selected entry that vanished clears, and a changed file reloads. */
  private checkSelected(): void {
    if (this.selectedKey === null) return;
    const entry = this.list.item(this.selectedKey);
    if (!entry) {
      this.showList(this.hasFocus());
      this.selectedKey = null;
      this.selectedModified = null;
      this.list.select(null);
      this.setPreviewShown(false);
      void this.preview.show(null);
      this.opts.onChange();
    } else if (!entry.isDir && this.selectedModified !== null && entry.modified !== this.selectedModified) {
      this.selectedModified = entry.modified;
      this.preview.diskChanged(entry.modified);
    }
  }

  private selectEntry(entry: FileItem): void {
    const changed = entry.key !== this.selectedKey;
    this.selectedKey = entry.key;
    if (entry.isDir) {
      if (this.previewExpanded) this.showList(this.hasFocus());
      this.selectedModified = null;
      this.setPreviewShown(false);
      void this.preview.show(null);
    } else {
      const path = joinKey(this.currentPath, entry.key);
      const range = this.takeRange(path);
      if (changed || this.preview.path === null) {
        this.setPreviewShown(true);
        this.selectedModified = entry.modified;
        void this.preview.show(path, entry.size, range);
      } else {
        if (this.selectedModified === null) this.selectedModified = entry.modified;
        // The file is already on screen, so only the band moves.
        if (range !== null) void this.preview.show(path, entry.size, range);
      }
    }
    if (changed) this.opts.onChange();
  }

  private activate(entry: FileItem): void {
    const path = joinKey(this.currentPath, entry.key);
    if (entry.isDir && this.view === 'tree') void this.toggleFolder(entry, !entry.open);
    else if (entry.isDir) void this.navigate(path, null, true);
    else this.openInEditor(path);
  }

  private goUp(): void {
    const parent = parentWithin(this.rootPath, this.currentPath);
    if (parent === null) return;
    void this.navigate(parent, baseName(this.currentPath), true);
  }

  private goBack(): void {
    const h = back(this.history);
    if (h === this.history) return;
    this.history = h;
    void this.navigate(currentFolder(h)!, null, false);
  }

  private goForward(): void {
    const h = forward(this.history);
    if (h === this.history) return;
    this.history = h;
    void this.navigate(currentFolder(h)!, null, false);
  }

  private isPinned(folder: string): boolean {
    return this.opts.getPinnedFolders().some((p) => samePath(p, folder));
  }

  private togglePin(folder = this.currentPath): void {
    if (this.isPinned(folder) && this.opts.onUnpin) this.opts.onUnpin(folder);
    else this.opts.onPin(folder, true);
  }

  private openInEditor(path: string): void {
    if (this.opts.onOpenInEditor) this.opts.onOpenInEditor(path);
    else void openInEditor(path);
  }

  /** Move to's targets for rows in the folder `folderKey`: the pinned folders, then its subfolders. */
  private moveTargets(folderKey: string, selection: readonly FileItem[]): MoveTarget[] {
    const here = joinKey(this.currentPath, folderKey);
    const out: MoveTarget[] = [];
    const add = (path: string, label: string) => {
      if (samePath(path, here)) return;
      if (out.some((t) => samePath(t.path, path))) return;
      out.push({ label, path });
    };
    for (const p of this.opts.getPinnedFolders()) {
      add(p, samePath(p, this.rootPath) ? baseName(p) : insertPathText(this.rootPath, p));
    }
    for (const e of this.list.childrenOf(folderKey) ?? []) {
      const key = childKey(folderKey, e.name);
      if (e.isDir && !selection.some((x) => x.key === key)) add(joinKey(this.currentPath, key), `${e.name}/`);
    }
    return out;
  }

  private openLocal(path: string): void {
    const url = pathToFileUrl(path);
    if (url === null) showToast('Only files on a local drive can open in the Local Browser');
    else this.opts.onOpenLocal?.(url);
  }

  // Paths are fixed when a menu is built, so a choice acts on the folder the menu was opened in.
  private rowMenu(entry: FileItem, selection: FileItem[]): MenuEntry[] {
    const folder = this.currentPath;
    const pathOf = (e: FileItem) => joinKey(folder, e.key);
    const handlers: FileRowMenuHandlers<FileItem> = {
      openTerminalHere: (e) => this.opts.onOpenTerminalHere(pathOf(e)),
      openInExplorer: (e) => openFolder(pathOf(e)),
      searchHere: (e) => this.opts.onSearchHere(pathOf(e)),
      openInEditor: (e) => this.openInEditor(pathOf(e)),
      openInLocalBrowser: this.opts.onOpenLocal && ((e) => this.openLocal(pathOf(e))),
      openInDatabase: this.opts.onOpenDatabase && ((e) => this.opts.onOpenDatabase?.(pathOf(e))),
      copyPath: (es) => {
        if (es.length === 1) void copyPath(pathOf(es[0]));
        else void copyText(es.map((e) => copiedPathText(pathOf(e), platformOs())).join('\n'), 'paths');
      },
      insertPath: (es) => this.opts.onInsertPaths(es.map(pathOf), this.rootPath),
      moveTo: (files, toDir) => void this.movePaths(files.map(pathOf), toDir),
      rename: (e) => this.list.startRename(e),
      pin: (e) => this.opts.onPin(pathOf(e), e.isDir),
      cut: (es) => void putFiles(es.map(pathOf), true),
      copy: (es) => void putFiles(es.map(pathOf), false),
      pasteInto: (e) => void this.pasteInto(pathOf(e)),
      delete: (es) => void this.deletePaths(es.map(pathOf)),
    };
    return fileRowMenuItems(entry, selection, this.moveTargets(parentKey(entry.key), selection), handlers);
  }

  private startRowDrag(entries: FileItem[], e: PointerEvent): void {
    const paths = this.pathsOf(entries);
    // Files from one folder skip it as a target; from several (the tree), no folder is skipped.
    const parents = new Set(entries.map((x) => parentKey(x.key)));
    const from = parents.size === 1 ? joinKey(this.currentPath, [...parents][0]) : '';
    const move = entries.every((x) => !x.isDir) ? { paneId: this.paneId, folder: from } : undefined;
    this.opts.onPathDragStart?.(paths, e, move);
  }

  private folderMenu(): MenuEntry[] {
    const folder = this.currentPath;
    return folderMenuItems(
      { pinned: this.isPinned(folder), tree: this.view === 'tree' },
      {
        openTerminalHere: () => this.opts.onOpenTerminalHere(folder),
        openInExplorer: () => openFolder(folder),
        searchHere: () => this.opts.onSearchHere(folder),
        copyPath: () => void copyPath(folder),
        paste: () => void this.pasteInto(folder),
        togglePin: () => this.togglePin(folder),
        toggleTree: () => this.toggleView(),
      },
    );
  }

  private previewMenu(): MenuEntry[] {
    const text = this.preview.selectedText();
    return filePreviewMenuItems(
      { hasSelection: text !== '', path: this.preview.path, canFind: this.preview.findable },
      {
        copy: () => void copyText(text, 'text'),
        find: () => void this.preview.openFind(),
        openInEditor: (path) => this.openInEditor(path),
        copyPath: (path) => void copyPath(path),
      },
    );
  }

  private showNotice(folder: string, err: unknown): void {
    if (this.previewExpanded) {
      const focused = this.hasFocus();
      this.showList(false);
      if (focused) this.body.focus();
    }
    const head = document.createElement('div');
    head.className = 'files-notice-head';
    head.textContent = 'This folder could not be opened:';
    const path = document.createElement('div');
    path.className = 'files-notice-path';
    path.textContent = folder;
    const detail = document.createElement('div');
    detail.className = 'files-notice-detail';
    detail.textContent = errorText(err);
    this.notice.replaceChildren(head, path, detail);
    this.notice.hidden = false;
    this.body.classList.add('missing');
  }

  private hideNotice(): void {
    this.notice.hidden = true;
    this.notice.replaceChildren();
    this.body.classList.remove('missing');
  }

  private renderCrumb(): void {
    this.crumb.update({
      root: this.rootPath,
      folder: this.currentPath,
      history: this.history,
      pinned: this.isPinned(this.currentPath),
      sort: this.sort,
      tree: this.view === 'tree',
      hiddenColumns: this.hiddenColumns,
    });
  }

  private hasFocus(): boolean {
    return this.host.contains(document.activeElement);
  }

  /** Fills the pane with a text preview, hiding the list, breadcrumb, and divider. */
  private setPreviewExpanded(focus: boolean): void {
    if (this.previewExpanded || !this.preview.expandable) return;
    this.previewExpanded = true;
    this.body.classList.add('preview-expanded');
    this.preview.setExpanded(true);
    if (focus && this.hasFocus()) this.preview.focus();
    this.opts.onChange();
  }

  /**
   * Brings the list back beside the preview with the previewed entry selected. The divider
   * returns where it was, since `split` and the list's flex-basis are untouched while hidden.
   */
  private showList(focus: boolean): void {
    if (!this.previewExpanded) return;
    this.previewExpanded = false;
    this.body.classList.remove('preview-expanded');
    this.preview.setExpanded(false);
    this.opts.onChange();
    // Re-selecting scrolls the row into view, which did nothing while the list was hidden.
    this.list.select(this.selectedKey);
    if (focus) this.list.focus();
  }

  /** The preview and divider show only while a file is selected; otherwise the list fills the pane. */
  private setPreviewShown(shown: boolean): void {
    this.body.classList.toggle('no-preview', !shown);
  }

  private applySplit(): void {
    this.left.style.flexBasis = `${this.split * 100}%`;
  }

  private onKeyDown(e: KeyboardEvent): void {
    const action = lookup(this.opts.keymap(), e);
    if ((action?.type === 'find' && this.preview.openFind()) || (action?.type === 'goToLine' && this.preview.openGoToLine())) {
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    if ((action?.type === 'send' || action?.type === 'sendWithText') && this.preview.canSend && this.preview.el.contains(e.target as Node)) {
      void this.preview.send(action.type === 'sendWithText');
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    // An open find bar takes Esc first and stops it there.
    if (
      this.previewExpanded &&
      e.key === 'Escape' &&
      !e.ctrlKey &&
      !e.altKey &&
      !e.shiftKey &&
      !e.metaKey &&
      !e.defaultPrevented &&
      !e.isComposing &&
      this.preview.el.contains(e.target as Node)
    ) {
      this.showList(true);
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    // The preview's editors run the same lookup on their own keys.
    if (this.preview.el.contains(e.target as Node)) return;
    if (action && !textFieldOwns(action) && this.opts.dispatch(action)) {
      e.preventDefault();
      e.stopPropagation();
    }
  }

  private listen(target: EventTarget, type: string, fn: (e: Event) => void): void {
    target.addEventListener(type, fn);
    this.listeners.push(() => target.removeEventListener(type, fn));
  }
}
