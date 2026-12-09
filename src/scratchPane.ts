import './scratchPane.css';
import { DebouncedSaver } from './debouncedSaver';
import { lookup, type Action, type Keymap } from './keymap';
import type { CellSize } from './layout';
import { toFontFamily } from './pane';
import type { PaneView } from './paneView';
import {
  isScratchEmpty,
  SCRATCH_SAVE_DELAY_MS,
  scratchAppendText,
  scratchMenuExtras,
  scratchTitle,
} from './scratchModel';
import type { Settings } from './settings';
import { setHintedTitle } from './keyHints';
import { setTextFieldExtras } from './textFieldMenu';
import { textFieldOwns } from './textPaneKeys';
import { textZoom } from './textZoomStore';
import { showToast } from './toast';
import { ZoomButtons } from './zoomButtons';

export interface ScratchPaneOptions {
  host: HTMLElement;
  paneId: string;
  scratchId: string;
  settings: Settings;
  /** Initial text; a promise leaves the pad read-only until it settles. */
  text?: string | Promise<string>;
  keymap: () => Keymap;
  dispatch: (action: Action) => boolean;
  onFocus: () => void;
  onChange: (text: string) => void;
  onSend: (text: string) => void;
  save: (id: string, text: string) => Promise<void>;
  saveAs: (text: string) => Promise<string | null>;
  /** Save as wrote the pad's current text to `path`; the workspace turns the pad into that file. */
  onSavedAs: (path: string) => void;
}

/** A plain text scratch pad (docs/design/files.md section 4.15). */
export class ScratchPane implements PaneView {
  readonly kind = 'scratch' as const;
  readonly paneId: string;
  readonly folder = null;
  readonly scratchId: string;
  private readonly host: HTMLElement;
  private readonly body: HTMLElement;
  private readonly area: HTMLTextAreaElement;
  private readonly sendBtn: HTMLButtonElement;
  private readonly saver: DebouncedSaver<string>;
  private readonly opts: ScratchPaneOptions;
  private fontSize: number;
  private zoom = 1;
  private canSend = true;
  private disposed = false;
  private saveCancelled = false;
  /** The file's text could not be read; the pad stays read-only so nothing can overwrite it. */
  private loadFailed = false;
  /** Settles once the file's text is in the pad (true) or the load failed or the pad closed (false). */
  private loaded: Promise<boolean> = Promise.resolve(true);
  private readonly listeners: Array<() => void> = [];

  constructor(opts: ScratchPaneOptions) {
    this.opts = opts;
    this.host = opts.host;
    this.paneId = opts.paneId;
    this.scratchId = opts.scratchId;

    this.host.style.display = 'flex';
    this.host.style.flexDirection = 'column';
    this.body = document.createElement('div');
    this.body.className = 'pane-body scratch-body';
    this.body.style.cssText = 'position: relative; z-index: 1; flex: 1 1 auto; min-width: 0; min-height: 0;';

    const toolbar = document.createElement('div');
    toolbar.className = 'scratch-toolbar';
    this.sendBtn = this.button(toolbar, 'Send', 'Paste into the last focused terminal', () => this.send());
    setHintedTitle(this.sendBtn, 'Paste into the last focused terminal', 'send');
    this.button(toolbar, 'Copy', 'Copy all text', () => this.copy());
    this.button(toolbar, 'Clear', 'Empty the pad', () => this.clear());
    this.button(toolbar, 'Save as', 'Save to a file', () => void this.saveToFile());

    this.area = document.createElement('textarea');
    this.area.className = 'scratch-text';
    this.area.spellcheck = false;
    this.fontSize = opts.settings.font.size;
    this.applySettings(opts.settings);
    const zoom = new ZoomButtons(
      '',
      'scratch',
      textZoom('scratch'),
      (z) => {
        this.zoom = z;
        this.body.style.setProperty('--scratch-zoom', String(z));
      },
      this.body,
    );
    toolbar.append(zoom.el);
    this.body.append(toolbar, this.area);
    setTextFieldExtras(this.area, () =>
      scratchMenuExtras(
        { canSend: this.canSend },
        { send: () => this.send(), copyAll: () => this.copy(), clear: () => this.clear(), saveAs: () => void this.saveToFile() },
      ),
    );
    this.host.appendChild(this.body);

    this.saver = new DebouncedSaver(
      () => this.area.value,
      (text) => (this.saveCancelled ? Promise.resolve() : opts.save(this.scratchId, text)),
      SCRATCH_SAVE_DELAY_MS,
    );

    this.listen(this.area, 'input', () => this.changed());
    this.listen(this.area, 'keydown', (e) => this.onKeyDown(e as KeyboardEvent));
    this.listen(this.host, 'focusin', () => opts.onFocus());

    if (opts.text instanceof Promise) {
      this.area.readOnly = true;
      this.loaded = opts.text.then(
        (t) => {
          if (this.disposed) return false;
          this.area.value = t;
          this.area.readOnly = false;
          return true;
        },
        (e) => {
          if (this.disposed) return false;
          // Left read-only: editing or clearing would save over the text that was never read.
          this.loadFailed = true;
          showToast(`Could not load the scratch pad: ${e}`);
          return false;
        },
      );
    } else if (opts.text) {
      this.area.value = opts.text;
    }
  }

  get text(): string {
    return this.area.value;
  }

  /** A pad whose file failed to load is not empty: it holds text this page could not read. */
  isEmpty(): boolean {
    return !this.loadFailed && isScratchEmpty(this.area.value);
  }

  title(): string {
    return scratchTitle(this.area.value);
  }

  /** Saves pending text now. */
  async flush(): Promise<void> {
    try {
      await this.saver.flush();
    } catch (e) {
      showToast(`Could not save the scratch pad: ${e}`);
    }
  }

  /** Stops saving, for a pad whose file is being deleted; resolves once no save can recreate it. */
  cancelSave(): Promise<void> {
    this.saveCancelled = true;
    return this.saver.cancel();
  }

  /** Disables Send while the tab has no terminal. */
  setCanSend(enabled: boolean): void {
    this.canSend = enabled;
    this.sendBtn.disabled = !enabled;
  }

  focus(): void {
    this.area.focus();
  }

  /**
   * Adds text at the end of the pad, after one blank line, without moving the caret, selection, or
   * scroll position. Resolves true once the text is in the pad, false if it was not applied (the pad
   * closed, or its file failed to load, so writing now would overwrite the file).
   */
  async append(text: string): Promise<boolean> {
    if (!(await this.loaded) || this.disposed) return false;
    const { selectionStart, selectionEnd, scrollTop } = this.area;
    const end = this.area.value.length;
    const addition = scratchAppendText(this.area.value, text);
    if (addition.length === 0) return true;
    // The restore keeps the user's selection exactly where it was; setRangeText does not promise that.
    this.area.setRangeText(addition, end, end, 'preserve');
    if (this.area.selectionStart !== selectionStart || this.area.selectionEnd !== selectionEnd) {
      this.area.setSelectionRange(selectionStart, selectionEnd);
    }
    this.area.scrollTop = scrollTop;
    this.changed();
    return true;
  }

  /** Replaces the selection (or inserts at the caret) and leaves the caret after the text. */
  insertAtCaret(text: string): boolean {
    if (this.disposed || this.area.readOnly) return false;
    this.area.focus();
    // execCommand keeps the insertion on the textarea's native undo stack; setRangeText does not.
    if (document.execCommand('insertText', false, text)) return true;
    const { selectionStart: start, selectionEnd: end } = this.area;
    this.area.setRangeText(text, start, end, 'end');
    this.area.dispatchEvent(new Event('input'));
    return true;
  }

  setExpanded(_expanded: boolean): void {}

  applySettings(settings: Settings): void {
    this.area.style.fontFamily = toFontFamily(settings.font.family);
    this.fontSize = settings.font.size;
    this.area.style.fontSize = `calc(${settings.font.size}px * var(--scratch-zoom, 1))`;
  }

  cellSize(): CellSize {
    const cs = getComputedStyle(this.area);
    const probe = document.createElement('span');
    probe.textContent = 'M'.repeat(10);
    probe.style.cssText = 'position: absolute; visibility: hidden; white-space: pre; font: inherit;';
    this.area.parentElement!.appendChild(probe);
    // Measured at the unzoomed size, as the other text panes are, so zooming the pad does not
    // change which splits and resizes the layout allows.
    probe.style.fontFamily = cs.fontFamily;
    probe.style.fontSize = `${this.fontSize}px`;
    const width = probe.getBoundingClientRect().width / 10;
    probe.remove();
    const lh = parseFloat(cs.lineHeight);
    const height = Number.isFinite(lh) ? lh / this.zoom : this.fontSize * 1.2;
    const innerPadX = parseFloat(cs.paddingLeft) + parseFloat(cs.paddingRight);
    const innerPadY = parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom);
    return {
      width,
      height,
      // Everything in the host outside the textarea's content box: borders, strip, toolbar, padding.
      padX: this.host.offsetWidth - this.area.clientWidth + innerPadX + 1,
      padY: this.host.offsetHeight - this.area.clientHeight + innerPadY + 1,
    };
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    for (const off of this.listeners) off();
    this.listeners.length = 0;
    this.body.remove();
  }

  private changed(): void {
    this.opts.onChange(this.area.value);
    this.saver.schedule();
  }

  private send(): void {
    if (this.canSend) this.opts.onSend(this.area.value);
  }

  private copy(): void {
    navigator.clipboard.writeText(this.area.value).catch((e) => showToast(`Could not copy: ${e}`));
  }

  private clear(): void {
    if (this.area.readOnly) return;
    this.area.value = '';
    this.changed();
    this.area.focus();
  }

  private async saveToFile(): Promise<void> {
    const text = this.area.value;
    try {
      const path = await this.opts.saveAs(text);
      if (!path || this.disposed) return;
      // Text typed while the dialog was open is not in the file, so the pad stays a pad.
      if (this.area.value === text) this.opts.onSavedAs(path);
      else showToast(`Saved to ${path}`);
    } catch (e) {
      showToast(`Could not save: ${e}`);
    }
  }

  private onKeyDown(e: KeyboardEvent): void {
    const action = lookup(this.opts.keymap(), e);
    if (action?.type === 'send') {
      e.preventDefault();
      e.stopPropagation();
      this.send();
      return;
    }
    if (action && !textFieldOwns(action) && this.opts.dispatch(action)) {
      e.preventDefault();
      e.stopPropagation();
    }
  }

  private button(parent: HTMLElement, label: string, title: string, onClick: () => void): HTMLButtonElement {
    const b = document.createElement('button');
    b.type = 'button';
    b.textContent = label;
    b.title = title;
    b.addEventListener('click', onClick);
    parent.appendChild(b);
    return b;
  }

  private listen(target: EventTarget, type: string, fn: (e: Event) => void): void {
    target.addEventListener(type, fn);
    this.listeners.push(() => target.removeEventListener(type, fn));
  }
}
