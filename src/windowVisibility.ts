import { getCurrentWindow } from '@tauri-apps/api/window';

export function isWindowVisible(documentVisible: boolean, minimized: boolean): boolean {
  return documentVisible && !minimized;
}

/**
 * Reports whether the window is on screen: once at bind time, then only when the value changes.
 * The backdrop and the background git fetch both pause on it (docs/design/backdrop.md section 6.4).
 */
export function bindWindowVisibility(onChange: (visible: boolean) => void): void {
  let minimized = false;
  let last: boolean | undefined;
  const apply = () => {
    const visible = isWindowVisible(document.visibilityState === 'visible', minimized);
    if (visible === last) return;
    last = visible;
    onChange(visible);
  };

  // WebView2 reports a fully covered window as hidden here.
  document.addEventListener('visibilitychange', apply);
  apply();

  // Minimizing does not always flip visibilityState, so ask the window itself. Absent outside Tauri.
  try {
    const win = getCurrentWindow();
    const refresh = () =>
      win
        .isMinimized()
        .then((value) => {
          minimized = value;
          apply();
        })
        .catch(() => {});
    void win.onResized(() => void refresh()).catch(() => {});
    void refresh();
  } catch {
    // Plain browser: visibilitychange alone drives it.
  }
}

export type VisibilityWatch = (onChange: (visible: boolean) => void) => () => void;

/**
 * One `bind` shared by every watcher, made on the first watch. Each watcher hears the current
 * value at once and every change after, and can stop listening, which suits objects that come
 * and go (panes); `bindWindowVisibility` alone would add listeners nothing ever removes.
 */
export function createVisibilityWatch(bind: (onChange: (visible: boolean) => void) => void): VisibilityWatch {
  const watchers = new Set<(visible: boolean) => void>();
  let visible: boolean | undefined;
  return (onChange) => {
    if (visible === undefined) {
      visible = true;
      bind((v) => {
        visible = v;
        for (const w of [...watchers]) w(v);
      });
    }
    watchers.add(onChange);
    onChange(visible);
    return () => {
      watchers.delete(onChange);
    };
  };
}

/** The window's visibility for panes and stores: see `createVisibilityWatch`. */
export const watchWindowVisibility: VisibilityWatch = createVisibilityWatch(bindWindowVisibility);
