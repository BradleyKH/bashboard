import type { SchemaNode } from './databaseApi';
import { clampTreeWidth, NARROW_PANE_WIDTH, treeVisible } from './databasePaneModel';
import { SchemaTree } from './schemaTree';
import { startSplitDrag } from './splitDrag';
import type { Dialect } from './sqlDialect';

export interface DatabaseSidebarOptions {
  collapsed: boolean;
  /** The saved width in px; absent means the default. */
  width?: number;
  dialect: Dialect;
  load: (path: string[]) => Promise<SchemaNode[]>;
  onInsert: (text: string) => void;
  onRun: (sql: string) => void;
  onError: (message: string) => void;
  onSchemaChange: () => void;
  /** The user collapsed or expanded the tree, which the pane saves. */
  onCollapsedChange: () => void;
  /** A divider drag ended, leaving a new width for the pane to save. */
  onWidthChange: () => void;
}

/**
 * The Database pane's schema tree on the left (docs/design/database.md section 4.33) and the
 * toolbar button that shows and hides it. A pane narrower than `NARROW_PANE_WIDTH` hides the tree
 * whatever was saved; the button then shows it over the editor without changing the saved choice.
 * Beside the editor, the divider at its right edge sets its width.
 */
export class DatabaseSidebar {
  readonly element: HTMLElement;
  /** The drag handle between the tree and the editor; the pane places it after `element`. */
  readonly divider: HTMLElement;
  readonly toggle: HTMLButtonElement;
  readonly tree: SchemaTree;
  private collapsedValue: boolean;
  private widthValue: number;
  private narrow = false;
  private peek = false;
  private observer: ResizeObserver | null = null;

  constructor(private readonly opts: DatabaseSidebarOptions) {
    this.collapsedValue = opts.collapsed;
    this.widthValue = clampTreeWidth(opts.width);
    this.tree = new SchemaTree({
      load: opts.load,
      dialect: opts.dialect,
      onInsert: opts.onInsert,
      onRun: opts.onRun,
      onError: opts.onError,
      onSchemaChange: opts.onSchemaChange,
    });
    this.element = document.createElement('div');
    this.element.className = 'db-side';
    this.element.append(this.tree.element);
    this.applyWidth();

    this.divider = document.createElement('div');
    this.divider.className = 'db-side-divider';
    this.divider.title = 'Drag to resize';
    this.divider.addEventListener('pointerdown', (e) => this.onDividerDown(e));

    this.toggle = document.createElement('button');
    this.toggle.type = 'button';
    this.toggle.className = 'db-btn db-tree-toggle';
    this.toggle.textContent = 'Tree';
    this.toggle.addEventListener('click', () => this.onToggle());
    this.render();
  }

  get collapsed(): boolean {
    return this.collapsedValue;
  }

  get width(): number {
    return this.widthValue;
  }

  /** Watches `container`'s width to hide the tree in a narrow pane. */
  observe(container: HTMLElement): void {
    this.observer?.disconnect();
    this.observer = new ResizeObserver(() => {
      const width = container.clientWidth;
      // A hidden pane measures 0; keep the last state rather than treating it as narrow.
      if (width <= 0) return;
      const narrow = width < NARROW_PANE_WIDTH;
      if (narrow === this.narrow) return;
      this.narrow = narrow;
      this.peek = false;
      this.render();
    });
    this.observer.observe(container);
  }

  dispose(): void {
    this.observer?.disconnect();
    this.observer = null;
    this.tree.dispose();
    this.element.remove();
    this.divider.remove();
    this.toggle.remove();
  }

  private onToggle(): void {
    if (this.narrow) {
      this.peek = !this.peek;
    } else {
      this.collapsedValue = !this.collapsedValue;
      this.opts.onCollapsedChange();
    }
    this.render();
    if (treeVisible(this.collapsedValue, this.narrow, this.peek)) this.tree.focus();
  }

  private onDividerDown(e: PointerEvent): void {
    const container = this.element.parentElement;
    if (!container) return;
    startSplitDrag(
      e,
      this.divider,
      container,
      (fraction) => {
        this.widthValue = clampTreeWidth(fraction * container.clientWidth);
        this.applyWidth();
      },
      () => this.opts.onWidthChange(),
    );
  }

  private applyWidth(): void {
    this.element.style.flexBasis = `${this.widthValue}px`;
  }

  private render(): void {
    const visible = treeVisible(this.collapsedValue, this.narrow, this.peek);
    this.element.hidden = !visible;
    // The overlay floats over the editor at its own width, so only the docked tree resizes.
    this.divider.hidden = !visible || this.narrow;
    this.element.classList.toggle('overlay', this.narrow && visible);
    this.toggle.classList.toggle('active', visible);
    this.toggle.title = visible ? 'Hide the schema tree' : 'Show the schema tree';
    this.toggle.setAttribute('aria-pressed', String(visible));
  }
}
