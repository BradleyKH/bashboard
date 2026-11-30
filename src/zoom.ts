// Pane zoom state (docs/design/workspace.md section 4.2 "Zoom"). Pure data, no DOM.
import { type Layout, leaves } from './layout';

/** True when the tab has two or more expanded panes and `focusedId` is one of them. */
export function canZoom(tree: Layout | null, focusedId: string): boolean {
  return tree !== null && tree.kind === 'split' && leaves(tree).includes(focusedId);
}

/** The leaf `step` places after `focusedId` in reading order, wrapping. Null when there is no
 *  tree or only one pane. A `focusedId` that is not a leaf yields the first leaf going forward
 *  and the last going back. */
export function cyclePane(tree: Layout | null, focusedId: string, step: 1 | -1): string | null {
  if (!tree) return null;
  const ids = leaves(tree);
  if (ids.length < 2) return null;
  const at = ids.indexOf(focusedId);
  if (at < 0) return step === 1 ? ids[0] : ids[ids.length - 1];
  return ids[(at + step + ids.length) % ids.length];
}

/** Per-tab zoom. An entry remembers the tree and the focused pane at zoom time. */
export class PaneZoom {
  private readonly entries = new Map<string, { paneId: string; tree: Layout }>();

  /** Zooms the focused pane when the tab is not zoomed and can zoom, else unzooms.
   *  Returns true when the state changed. */
  toggle(tabId: string, tree: Layout | null, focusedId: string): boolean {
    if (this.entries.delete(tabId)) return true;
    if (!tree || !canZoom(tree, focusedId)) return false;
    this.entries.set(tabId, { paneId: focusedId, tree });
    return true;
  }

  /** The zoomed pane id, or null. Identity comparison is deliberate: every tree edit in
   *  TabStore and layout.ts produces a new object, so "the tree changed" is "not the same
   *  reference". A changed tree or a focus move drops the entry. */
  zoomed(tabId: string, tree: Layout | null, focusedId: string): string | null {
    const entry = this.entries.get(tabId);
    if (!entry) return null;
    if (tree !== entry.tree || focusedId !== entry.paneId) {
      this.entries.delete(tabId);
      return null;
    }
    return entry.paneId;
  }

  /** Moves an existing zoom to another leaf of the same tree, so zoom follows focus. False
   *  when the tab is not zoomed, the tree is not the one zoomed (identity), or `paneId` is
   *  not a leaf of it. */
  retarget(tabId: string, tree: Layout | null, paneId: string): boolean {
    const entry = this.entries.get(tabId);
    if (!entry || tree !== entry.tree || !leaves(tree).includes(paneId)) return false;
    entry.paneId = paneId;
    return true;
  }

  /** Ends the tab's zoom; true when it was zoomed. */
  end(tabId: string): boolean {
    return this.entries.delete(tabId);
  }

  forget(tabId: string): void {
    this.entries.delete(tabId);
  }
}
