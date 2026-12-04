/**
 * Scroll positions inside a pane host across a stretch out of the document (a tab switch, a
 * collapse), which resets every scroll offset in it (docs/design/workspace.md section 4.2).
 */

export type ScrollSnapshot = ReadonlyArray<{ el: Element; top: number; left: number }>;

/** How many frames a restore keeps retrying while content is still too short to scroll that far. */
const RETRY_FRAMES = 10;

/**
 * The scrolled elements under `host`. Terminals are left out: their output grows while they are
 * hidden, and xterm.js keeps its own place at the bottom or in the scrollback.
 */
export function captureScroll(host: HTMLElement): ScrollSnapshot {
  const out: { el: Element; top: number; left: number }[] = [];
  for (const el of host.querySelectorAll('*')) {
    if (el.scrollTop === 0 && el.scrollLeft === 0) continue;
    if (el.closest('.xterm')) continue;
    out.push({ el, top: el.scrollTop, left: el.scrollLeft });
  }
  return out;
}

/**
 * Puts the positions back once the host is in the document again. An editor may measure its
 * content a frame or more after it is shown, so a position the element cannot reach yet is
 * tried again on the next frames; one the user has scrolled away from meanwhile is left alone.
 */
export function restoreScroll(snapshot: ScrollSnapshot): void {
  let pending = snapshot.filter((s) => s.el.isConnected);
  const apply = (): void => {
    pending = pending.filter((s) => {
      s.el.scrollTop = s.top;
      s.el.scrollLeft = s.left;
      return Math.abs(s.el.scrollTop - s.top) > 1 || Math.abs(s.el.scrollLeft - s.left) > 1;
    });
  };
  apply();
  // Where each pending element sat after the last try; one the user has scrolled since is theirs.
  const lastTop = new Map<Element, number>(pending.map((s) => [s.el, s.el.scrollTop]));
  let frames = 0;
  const retry = (): void => {
    if (pending.length === 0 || ++frames > RETRY_FRAMES) return;
    pending = pending.filter((s) => s.el.isConnected && s.el.scrollTop === lastTop.get(s.el));
    apply();
    for (const s of pending) lastTop.set(s.el, s.el.scrollTop);
    requestAnimationFrame(retry);
  };
  if (pending.length > 0) requestAnimationFrame(retry);
}
