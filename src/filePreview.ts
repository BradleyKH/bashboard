import './filePreview.css';
import { BinaryNotice } from './binaryNotice';
import { languageIdFor } from './code/languages';
import { CsvView } from './csvView';
import { canOpenWithDefaultApp, openWithDefaultApp } from './editors';
import { ExpandPreviewButton } from './expandPreviewButton';
import { previewKind } from './filesModel';
import type { SentSelection } from './filesRouting';
import { setHintedTitle } from './keyHints';
import { GoToLine } from './goToLine';
import { ImageView } from './imageView';
import { restoreScroll } from './scrollMemory';
import type { Action, Keymap } from './keymap';
import { MarkdownModeToggle } from './markdownModeToggle';
import { samePath } from './markdownRender';
import { MarkdownView } from './markdownView';
import { PreviewFind } from './previewFind';
import { SaveIndicator } from './saveIndicator';
import { classifyReadError, fsReadText, type FileText } from './repoFiles';
import type { Settings } from './settings';
import { TextEditor } from './textEditor';
import { type LineRange, type LineTarget } from './lineRange';
import type { TextWrapKey } from './textWrapStore';
import { setTextFieldExtras } from './textFieldMenu';
import { item } from './contextMenuModel';
import { textZoom, type TextZoomKey } from './textZoomStore';
import { WrapToggle } from './wrapToggle';
import { ZoomButtons } from './zoomButtons';

export interface FilePreviewOptions {
  host: HTMLElement;
  settings: Settings;
  keymap: () => Keymap;
  dispatch: (action: Action) => boolean;
  /** A markdown link to another file; `path` is absolute. */
  onOpenFile: (path: string) => void;
  onOpenInEditor: (path: string) => void;
  /** The expand button was clicked; without it the preview has no expand button. */
  onToggleExpand?: () => void;
  /**
   * Every text file opens as code, in the editor with line numbers: the Search pane, whose results
   * point at source lines. Markdown gets a Raw / Preview toggle instead, Preview first.
   */
  source?: boolean;
  /** The `textZoom` key the zoom buttons save to; `filePreview` by default. */
  zoomKey?: TextZoomKey;
  /** The `textWrap` key the Wrap button saves to; `filePreview` by default. */
  wrapKey?: TextWrapKey;
  /** Shown while no file is previewed. */
  emptyText?: string;
  /** An edit in the preview was saved. */
  onSaved?: () => void;
  /** A save failed, or the failure ended (a save landed, or the file closed): marks the pane. */
  onSaveFailed?: (failed: boolean) => void;
  /** A file's editor closed with edits it could not save; `text` is the whole edited file. */
  onUnsavedEdits?: (path: string, text: string) => void;
  /**
   * A `show(path)` with a path settled; `expandable` is whether the file is a text preview that
   * can fill the pane. Not called for `show(null)`.
   */
  onShown?: (expandable: boolean) => void;
  /**
   * Send (docs/design/files.md section 4.35): the file and the selected lines, for the tab's
   * most recently focused terminal. Without it the preview has no Send button.
   */
  onSend?: (sel: SentSelection) => void;
}

/** How many files' scroll positions a preview keeps. */
const SCROLL_MEMORY = 50;

type Current =
  | { kind: 'markdown'; path: string; view: MarkdownView }
  | { kind: 'plain' | 'code'; path: string; view: TextEditor; find: PreviewFind; goTo: GoToLine | null }
  | { kind: 'csv'; path: string; view: CsvView }
  | { kind: 'image'; path: string; view: ImageView }
  | { kind: 'notice'; path: string; view: BinaryNotice };

/** The right half of a Files pane: shows the selected file (docs/design/files.md section 4.12). */
export class FilePreview {
  readonly el: HTMLElement;
  private readonly opts: FilePreviewOptions;
  /** Kept across files, so the zoom holds while browsing. */
  private readonly zoom: ZoomButtons;
  /** Code views only (plain text always wraps); kept across files, so the choice holds while browsing. */
  private readonly wrap: WrapToggle;
  private readonly expand: ExpandPreviewButton;
  /** Kept across files; on every text preview's toolbar while `onSend` is given. */
  private readonly sendBtn: HTMLButtonElement;
  /** The file's name, shown on the toolbar while expanded. */
  private readonly nameEl: HTMLSpanElement;
  /** Kept across files; each editor reports to it and resets it when disposed. */
  private readonly saveIndicator: SaveIndicator;
  /** Source mode's Raw / Preview toggle for markdown; kept across files, so the choice holds. */
  private readonly mdMode: MarkdownModeToggle | null;
  /** The last `show`'s line, so switching a markdown match to Raw lands on it. */
  private line: LineTarget = null;
  private settings: Settings;
  private current: Current | null = null;
  private generation = 0;
  /** Set by `invalidate`: the next `show` re-reads the file even when it is already on screen. */
  private stale = false;
  /** A heading to scroll to once a markdown link's target file is shown. */
  private pendingAnchor: { path: string; fragment: string } | null = null;
  /** Where each file shown in this preview was scrolled, most recent last, so returning to one resumes there. */
  private readonly scrolls = new Map<string, { top: number; left: number }>();

  constructor(opts: FilePreviewOptions) {
    this.opts = opts;
    this.settings = opts.settings;
    this.el = document.createElement('div');
    this.el.className = 'file-preview';
    const zoomKey = opts.zoomKey ?? 'filePreview';
    this.zoom = new ZoomButtons(
      '',
      zoomKey,
      textZoom(zoomKey),
      (zoom) => {
        this.el.style.setProperty('--preview-zoom', String(zoom));
        const c = this.current;
        if (c?.kind === 'code' || c?.kind === 'csv') c.view.relayout();
      },
      this.el,
    );
    this.wrap = new WrapToggle('', opts.wrapKey ?? 'filePreview', (wrap) => {
      const c = this.current;
      if (c?.kind === 'code') c.view.setWrap(wrap);
    });
    this.expand = new ExpandPreviewButton(() => this.opts.onToggleExpand?.());
    this.sendBtn = document.createElement('button');
    this.sendBtn.type = 'button';
    this.sendBtn.textContent = 'Send';
    setHintedTitle(this.sendBtn, 'Send the file and selected lines to the last focused terminal; Shift+click adds their text', 'send');
    // Keeps focus, and so the editor's selection, where it is.
    this.sendBtn.addEventListener('mousedown', (e) => e.preventDefault());
    this.sendBtn.addEventListener('click', (e) => void this.send(e.shiftKey));
    this.nameEl = document.createElement('span');
    this.nameEl.className = 'preview-file-name';
    this.nameEl.hidden = true;
    this.saveIndicator = new SaveIndicator({
      onRetry: () => void this.flush(),
      onFailedChange: (failed) => this.opts.onSaveFailed?.(failed),
    });
    this.mdMode = opts.source
      ? new MarkdownModeToggle(() => {
          const path = this.path;
          if (path === null) return;
          this.invalidate();
          void this.show(path, 0, this.line);
        })
      : null;
    if (opts.onSend) {
      setTextFieldExtras(this.el, (field) =>
        field.classList.contains('cm-content') && this.canSend
          ? [item('Send reference', () => void this.send(false)), item('Send with text', () => void this.send(true))]
          : [],
      );
    }
    opts.host.appendChild(this.el);
    this.showEmpty();
  }

  /** Whether Send has something to send: a text preview, with `onSend` given. */
  get canSend(): boolean {
    const k = this.current?.kind;
    return this.opts.onSend !== undefined && k !== undefined && k !== 'image' && k !== 'notice';
  }

  /**
   * Send (docs/design/files.md section 4.35): the file and the lines the editor's selection
   * touches, with their text when `withText` or when edits could not be saved, since the line
   * numbers then do not match the file on disk. Rendered markdown and a CSV table have no line
   * numbers, so they send the file alone, or with the selected text. False when nothing is sent.
   */
  async send(withText: boolean): Promise<boolean> {
    const c = this.current;
    const onSend = this.opts.onSend;
    if (!c || !onSend || !this.canSend) return false;
    const editor = c.kind === 'plain' || c.kind === 'code' ? c.view : c.kind === 'markdown' || c.kind === 'csv' ? c.view.textEditor : null;
    if (!editor) {
      const text = withText ? this.selectedText() : '';
      onSend({ path: c.path, lines: null, text: text === '' ? null : text });
      return true;
    }
    // Read before the save, which leaves the selection as it was.
    const { start, end, text } = editor.selectedLines();
    await editor.flush();
    if (this.current !== c) return false;
    onSend({ path: c.path, lines: { start, end }, text: withText || editor.unsaved ? text : null });
    return true;
  }

  /** True when the current file has a preview that can fill the pane (anything but a notice). */
  get expandable(): boolean {
    const k = this.current?.kind;
    return k !== undefined && k !== 'notice';
  }

  /** Shows the file name and the Show file list button, or the Expand preview button. */
  setExpanded(expanded: boolean): void {
    this.expand.set(expanded);
    this.nameEl.hidden = !expanded;
  }

  /** The path being previewed, or null. */
  get path(): string | null {
    return this.current?.path ?? null;
  }

  /**
   * Shows a file, or clears the preview for null. `size` (from the listing) lets a file over
   * the text cap skip the read. Pending edits in the previous file are saved first. `line`
   * (1-based, one line or a `LineRange`) scrolls a code view to it and marks it; other kinds
   * ignore it. The file already on screen is not re-read for it, unless `invalidate` ran since.
   */
  async show(path: string | null, size = 0, line: LineTarget = null): Promise<void> {
    const gen = ++this.generation;
    this.line = line;
    const anchor = this.takeAnchor(path);
    const c = this.current;
    if (path !== null && !this.stale && c?.path === path) {
      if (line !== null && c.kind === 'code') this.reveal(c.view, line);
      if (anchor !== null && c.kind === 'markdown') c.view.scrollToAnchor(anchor);
      return;
    }
    await this.flush();
    if (gen !== this.generation) return;
    this.stale = false;
    this.rememberScroll();
    this.clear();
    if (path === null) {
      this.showEmpty();
      return;
    }
    const name = path.split(/[\\/]/).pop() ?? path;
    const kind = previewKind(name, size);
    if (kind === 'binary') {
      await this.setNotice(gen, path, name, size, 'tooLarge');
      return;
    }
    try {
      if (kind === 'image') {
        const view = await ImageView.open(path);
        if (gen !== this.generation) {
          view.dispose();
          return;
        }
        view.toolbar.prepend(...this.expandButton(), this.fileName(path));
        this.current = { kind, path, view };
        this.el.replaceChildren(view.el);
        this.opts.onShown?.(true);
        return;
      }
      const file = await fsReadText(path);
      if (gen !== this.generation) return;
      this.mount(path, kind, file);
      const now = this.current;
      if (line !== null && now?.kind === 'code') this.reveal(now.view, line);
      this.opts.onShown?.(true);
      if (line === null && anchor === null) this.resumeScroll(path);
      // After onShown, which may expand the preview and so change where the heading sits.
      if (anchor !== null && now?.kind === 'markdown') requestAnimationFrame(() => now.view.scrollToAnchor(anchor));
    } catch (err) {
      if (gen !== this.generation) return;
      const failure = classifyReadError(err);
      if (failure === 'binary' || failure === 'tooLarge') {
        await this.setNotice(gen, path, name, size, failure);
        return;
      }
      this.setError(err);
      this.opts.onShown?.(false);
    }
  }

  /** A single line keeps `revealLine`'s centering; a span goes to the top third. */
  private reveal(view: TextEditor, target: number | LineRange): void {
    if (typeof target === 'number') view.revealLine(target);
    else view.revealRange(target.start, target.end);
  }

  /** The file may have changed on disk unseen; the next `show` reads it again. */
  invalidate(): void {
    this.stale = true;
  }

  /** The folder watch saw the selected entry's modified time change. */
  diskChanged(modified: number): void {
    const c = this.current;
    if (!c) return;
    if (c.kind === 'markdown' || c.kind === 'csv') void c.view.diskChanged(modified);
    else if (c.kind === 'image') c.view.diskChanged();
    else if (c.kind !== 'notice') c.view.diskChanged(modified);
  }

  focus(): void {
    const c = this.current;
    if (c && c.kind !== 'notice') c.view.focus();
  }

  /** Whether the preview has a find bar (a text preview). */
  get findable(): boolean {
    const c = this.current;
    return c !== null && c.kind !== 'notice' && c.kind !== 'image';
  }

  /** The page's selected text when the selection lies inside the preview, else ''. */
  selectedText(): string {
    const sel = window.getSelection();
    if (!sel || sel.isCollapsed || sel.rangeCount === 0) return '';
    if (!this.el.contains(sel.anchorNode) || !this.el.contains(sel.focusNode)) return '';
    return sel.toString();
  }

  /** Opens the find bar on a text preview; false when the preview has none. */
  openFind(): boolean {
    const c = this.current;
    if (!c || c.kind === 'notice' || c.kind === 'image') return false;
    (c.kind === 'markdown' || c.kind === 'csv' ? c.view.find : c.find).open();
    return true;
  }

  /** Opens the Go to line bar on a code view (line numbers); false for any other preview. */
  openGoToLine(): boolean {
    const c = this.current;
    if (c?.kind !== 'code' || !c.goTo) return false;
    c.goTo.open();
    return true;
  }

  applySettings(settings: Settings): void {
    this.settings = settings;
    const c = this.current;
    if (c && c.kind !== 'notice' && c.kind !== 'image') c.view.applySettings(settings);
  }

  /** The previewed file has edits that have not reached the disk (after `flush`, could not). */
  get unsaved(): boolean {
    const c = this.current;
    return (c?.kind === 'plain' || c?.kind === 'code' || c?.kind === 'markdown' || c?.kind === 'csv') && c.view.unsaved;
  }

  /** Saves pending edits; resolves once nothing is in flight. */
  async flush(): Promise<void> {
    const c = this.current;
    if (c && c.kind !== 'notice' && c.kind !== 'image') await c.view.flush();
  }

  dispose(): void {
    this.generation++;
    this.clear();
    this.saveIndicator.dispose();
    this.el.remove();
  }

  private mount(path: string, fileKind: 'markdown' | 'csv' | 'plain' | 'code', file: FileText): void {
    const { keymap, dispatch } = this.opts;
    const { text, modified, lossy } = file;
    const mdMode = fileKind === 'markdown' ? this.mdMode : null;
    const kind = !this.opts.source ? fileKind : mdMode?.mode === 'preview' ? 'markdown' : 'code';
    const modeEls = mdMode ? mdMode.els : [];
    // By the file's own kind: Search's source mode shows csv and txt as code, uncolored.
    const language = fileKind === 'markdown' ? 'markdown' : fileKind === 'code' ? languageIdFor(path) : null;
    if (kind === 'markdown') {
      const view = new MarkdownView({
        path,
        text,
        modified,
        lossy,
        settings: this.settings,
        keymap,
        dispatch,
        editable: !this.opts.source,
        saveStatus: this.saveIndicator,
        onUnsaved: (edited) => this.opts.onUnsavedEdits?.(path, edited),
        onOpenFile: (target, fragment) => {
          this.pendingAnchor = fragment === undefined ? null : { path: target, fragment };
          this.opts.onOpenFile(target);
        },
      });
      view.toolbar.prepend(...this.expandButton(), this.fileName(path));
      view.toolbar.append(...this.sendButton(), this.zoom.el, ...modeEls, this.saveIndicator.el);
      this.current = { kind, path, view };
      this.el.replaceChildren(view.el);
    } else if (kind === 'csv') {
      const view = new CsvView({
        path,
        text,
        modified,
        lossy,
        settings: this.settings,
        keymap,
        dispatch,
        onSaved: this.opts.onSaved,
        saveStatus: this.saveIndicator,
        onUnsaved: (edited) => this.opts.onUnsavedEdits?.(path, edited),
      });
      view.toolbar.prepend(...this.expandButton(), this.fileName(path));
      view.toolbar.append(...this.sendButton(), this.zoom.el, this.saveIndicator.el);
      this.current = { kind, path, view };
      this.el.replaceChildren(view.el);
    } else {
      const lineNumbers = kind === 'code';
      const view = new TextEditor({
        path,
        text,
        modified,
        lossy,
        settings: this.settings,
        keymap,
        dispatch,
        lineNumbers,
        wrap: lineNumbers ? this.wrap.wrap : true,
        onSaved: this.opts.onSaved,
        language,
        saveStatus: this.saveIndicator,
        onUnsaved: (edited) => this.opts.onUnsavedEdits?.(path, edited),
      });
      const find = new PreviewFind(() => view.findSurface());
      // Only code has line numbers to aim at; plain text wraps.
      const goTo = lineNumbers
        ? new GoToLine({
            lineCount: () => view.lineCount,
            reveal: ({ line, column }) => view.revealLine(line, column),
            done: () => view.focus(),
          })
        : null;
      this.current = { kind, path, view, find, goTo };
      const bars = goTo ? [find.bar, goTo.bar] : [find.bar];
      const wrapEls = lineNumbers ? [this.wrap.el] : [];
      this.el.replaceChildren(
        framed(view.el, find, bars, [...this.sendButton(), ...wrapEls, this.zoom.el, ...modeEls, this.saveIndicator.el], [...this.expandButton(), this.fileName(path)]),
      );
    }
  }

  /**
   * The pending heading for `path`. It survives `show(null)`, which a Files pane sends while it
   * lists the link's folder, and any file shown clears it, so a stale one never fires later.
   */
  private takeAnchor(path: string | null): string | null {
    if (path === null) return null;
    const pending = this.pendingAnchor;
    this.pendingAnchor = null;
    return pending !== null && samePath(pending.path, path) ? pending.fragment : null;
  }

  private sendButton(): HTMLElement[] {
    return this.opts.onSend ? [this.sendBtn] : [];
  }

  /** The element the current view scrolls: the editor's when one is open, else the rendered body. */
  private scroller(): HTMLElement | null {
    return this.el.querySelector<HTMLElement>('.cm-scroller') ?? this.el.querySelector<HTMLElement>('.markdown-body, .csv-body');
  }

  private rememberScroll(): void {
    const c = this.current;
    const el = this.scroller();
    if (!c || !el) return;
    this.scrolls.delete(c.path);
    if (el.scrollTop === 0 && el.scrollLeft === 0) return;
    this.scrolls.set(c.path, { top: el.scrollTop, left: el.scrollLeft });
    if (this.scrolls.size > SCROLL_MEMORY) this.scrolls.delete(this.scrolls.keys().next().value!);
  }

  private resumeScroll(path: string): void {
    const at = this.scrolls.get(path);
    const el = this.scroller();
    if (at && el) restoreScroll([{ el, ...at }]);
  }

  private expandButton(): HTMLElement[] {
    return this.opts.onToggleExpand ? [this.expand.el] : [];
  }

  private fileName(path: string): HTMLSpanElement {
    this.nameEl.textContent = path.split(/[\\/]/).pop() ?? path;
    this.nameEl.title = path;
    return this.nameEl;
  }

  private async setNotice(
    gen: number,
    path: string,
    name: string,
    size: number,
    why: 'binary' | 'tooLarge',
  ): Promise<void> {
    const canOpen = await canOpenWithDefaultApp(path);
    if (gen !== this.generation) return;
    const view = new BinaryNotice({
      name,
      size,
      reason: why === 'binary' ? 'Binary file.' : 'Too large to preview.',
      onOpenInEditor: () => this.opts.onOpenInEditor(path),
      onOpenWithDefaultApp: canOpen ? () => void openWithDefaultApp(path) : undefined,
    });
    this.current = { kind: 'notice', path, view };
    this.el.replaceChildren(view.el);
    this.opts.onShown?.(false);
  }

  private setError(err: unknown): void {
    const div = document.createElement('div');
    div.className = 'preview-empty preview-error';
    const text = typeof err === 'string' ? err : err instanceof Error ? err.message : String(err);
    div.textContent = `Could not read the file: ${text}`;
    this.el.replaceChildren(div);
  }

  private showEmpty(): void {
    const div = document.createElement('div');
    div.className = 'preview-empty';
    div.textContent = this.opts.emptyText ?? 'Select a file to preview it.';
    this.el.replaceChildren(div);
  }

  private clear(): void {
    const c = this.current;
    if (c?.kind === 'plain' || c?.kind === 'code') {
      c.find.dispose();
      c.goTo?.dispose();
    }
    c?.view.dispose();
    this.current = null;
    this.el.replaceChildren();
  }
}

/** A view under a toolbar holding the expand button and file name, its find button, its bars, then the wrap and zoom buttons and the save indicator. */
function framed(view: HTMLElement, find: PreviewFind, bars: HTMLElement[], trailing: HTMLElement[], leading: HTMLElement[]): HTMLElement {
  const frame = document.createElement('div');
  frame.className = 'preview-frame';
  const toolbar = document.createElement('div');
  toolbar.className = 'preview-toolbar';
  toolbar.append(...leading, find.button, ...bars, ...trailing);
  frame.append(toolbar, view);
  return frame;
}
