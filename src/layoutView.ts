import { DIVIDER_PX, type Layout, type Path, type Split } from './layout';
import { captureScroll, restoreScroll, type ScrollSnapshot } from './scrollMemory';

export type LayoutViewHooks = {
  onRatioChange(path: Path, ratio: number): void;
  clampRatio(path: Path, ratio: number): number;
};

/** A host with this attribute holds an iframe, which reloads whenever it leaves the document. */
export const KEEP_ALIVE_ATTR = 'data-keep-alive';

/** Chromium's state-preserving move (`moveBefore`), missing from older engines. */
const canMove = typeof Element !== 'undefined' && 'moveBefore' in Element.prototype;

/** Renders a Layout as nested flex containers around caller-owned pane hosts. */
export class LayoutView {
  /** Holds keep-alive hosts while they are off screen, so their documents stay loaded. */
  private park: HTMLElement | null = null;
  /** The hosts the last render put on screen. */
  private shown = new Set<HTMLElement>();
  /** Scroll positions of hosts taken off screen, put back when they return. */
  private readonly scrolls = new WeakMap<HTMLElement, ScrollSnapshot>();

  constructor(
    private readonly root: HTMLElement,
    private readonly hooks: LayoutViewHooks,
  ) {}

  render(tree: Layout, hosts: Map<string, HTMLElement>, focusedId: string): void {
    for (const [id, host] of hosts) host.classList.toggle('focused', id === focusedId);
    const live = new Set(hosts.values());
    const slots = new Map<HTMLElement, HTMLElement>();
    const placed = new Set<HTMLElement>();
    // Hosts are re-parented, never recreated, so xterm and its canvas survive a rebuild.
    // Hosts missing from the tree are dropped with the old containers.
    const built = this.build(tree, hosts, [], slots, placed);
    for (const host of this.shown) if (!placed.has(host)) this.saveScroll(host);
    if (canMove) {
      // A plain append detaches and reattaches a node, which reloads an iframe inside it and
      // resets every scroll position in it, so the new tree goes in beside the old one and each
      // host on screen moves into it with moveBefore. A keep-alive host left out of the tree
      // waits in the park.
      const old = [...this.root.children];
      this.root.append(built);
      for (const [slot, host] of slots) {
        host.style.flex = slot.style.flex;
        slot.parentElement!.moveBefore(host, slot);
        slot.remove();
      }
      // A tab of one pane has its host as the root's child, which may have just moved.
      const moved = new Set(slots.values());
      for (const el of old) {
        if (moved.has(el as HTMLElement)) continue;
        for (const host of el.querySelectorAll<HTMLElement>(`[${KEEP_ALIVE_ATTR}]`)) this.keep(host);
        if (el.hasAttribute(KEEP_ALIVE_ATTR)) this.keep(el as HTMLElement);
        else el.remove();
      }
    } else {
      this.root.replaceChildren(built);
    }
    const only = this.root.firstElementChild as HTMLElement | null;
    if (only) only.style.flex = '1 1 0';
    for (const host of [...(this.park?.children ?? [])]) if (!live.has(host as HTMLElement)) host.remove();
    for (const host of placed) {
      const snapshot = this.scrolls.get(host);
      if (!snapshot) continue;
      this.scrolls.delete(host);
      restoreScroll(snapshot);
    }
    this.shown = placed;
  }

  /** Remembers a host's scroll positions as it leaves the screen, since detaching resets them. */
  private saveScroll(host: HTMLElement): void {
    if (host.isConnected) this.scrolls.set(host, captureScroll(host));
  }

  /** Empties the view, parking keep-alive hosts rather than dropping them. */
  clear(): void {
    for (const host of this.shown) this.saveScroll(host);
    this.shown = new Set();
    if (canMove) for (const host of this.root.querySelectorAll<HTMLElement>(`[${KEEP_ALIVE_ATTR}]`)) this.keep(host);
    this.root.replaceChildren();
  }

  /**
   * Moves a keep-alive host into the hidden park, keeping its iframe loaded while it is off
   * screen. A host that is not yet in the document is placed there too, so its page starts loading.
   */
  keep(host: HTMLElement): void {
    if (!canMove || !host.hasAttribute(KEEP_ALIVE_ATTR)) return;
    if (!this.park) {
      this.park = document.createElement('div');
      this.park.className = 'pane-park';
      this.park.hidden = true;
      document.body.append(this.park);
    }
    if (host.isConnected) this.park.moveBefore(host, null);
    else this.park.append(host);
  }

  private build(
    node: Layout,
    hosts: Map<string, HTMLElement>,
    path: Path,
    slots: Map<HTMLElement, HTMLElement>,
    placed: Set<HTMLElement>,
  ): HTMLElement {
    if (node.kind === 'pane') {
      const host = hosts.get(node.paneId);
      if (!host) throw new Error(`no host for pane ${node.paneId}`);
      placed.add(host);
      if (!canMove || !host.isConnected) return host;
      const slot = document.createElement('div');
      slots.set(slot, host);
      return slot;
    }
    const el = document.createElement('div');
    el.className = `split ${node.dir}`;
    const a = this.build(node.a, hosts, [...path, 'a'], slots, placed);
    const b = this.build(node.b, hosts, [...path, 'b'], slots, placed);
    this.setBasis(a, node.ratio);
    b.style.flex = '1 1 0';
    el.append(a, this.makeDivider(node, path, el), b);
    return el;
  }

  private setBasis(a: HTMLElement, ratio: number): void {
    a.style.flex = `0 0 calc(${ratio} * (100% - ${DIVIDER_PX}px))`;
  }

  private makeDivider(node: Split, path: Path, container: HTMLElement): HTMLElement {
    // Read at drag time: a host on screen replaces its slot after the divider is made.
    const a = (): HTMLElement => container.firstElementChild as HTMLElement;
    const div = document.createElement('div');
    div.className = `divider ${node.dir}`;
    const horizontal = node.dir === 'row';
    let last = node.ratio;
    let dragging = false;

    const ratioAt = (e: PointerEvent): number => {
      const rect = container.getBoundingClientRect();
      const avail = (horizontal ? rect.width : rect.height) - DIVIDER_PX;
      if (avail <= 0) return last;
      const pos = horizontal ? e.clientX - rect.left : e.clientY - rect.top;
      return this.hooks.clampRatio(path, (pos - DIVIDER_PX / 2) / avail);
    };

    div.addEventListener('pointerdown', (e) => {
      if (e.button !== 0) return;
      dragging = true;
      div.setPointerCapture(e.pointerId);
      div.classList.add('dragging');
      document.body.classList.add('resizing', node.dir);
      e.preventDefault();
    });
    div.addEventListener('pointermove', (e) => {
      if (!dragging) return;
      last = ratioAt(e);
      this.setBasis(a(), last);
    });
    const end = (e: PointerEvent): void => {
      if (!dragging) return;
      dragging = false;
      div.releasePointerCapture(e.pointerId);
      div.classList.remove('dragging');
      document.body.classList.remove('resizing', 'row', 'column');
      this.hooks.onRatioChange(path, last);
    };
    div.addEventListener('pointerup', end);
    div.addEventListener('pointercancel', end);
    return div;
  }
}
