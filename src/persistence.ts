import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type { Favorite } from './favorites';
import type { NamedLayout } from './layouts';
import type { GlobalPinsFile } from './globalPins';
import type { ReposFile } from './repos';
import type { SavedWorkspace } from './savedWorkspace';
import { SaveQueue } from './saveQueue';

const saves = new SaveQueue();

/** One entry of the core's shell activity sweep (docs/design/terminal.md section 3.1). */
export interface PtyActivity {
  id: number;
  busy: boolean;
}

/** The core treats both files as opaque JSON, so loads return unvalidated data. */
export function workspaceLoad(): Promise<unknown> {
  return invoke<unknown>('workspace_load');
}

export function workspaceSave(data: SavedWorkspace): Promise<void> {
  return saves.run('workspace', () => invoke<void>('workspace_save', { data }));
}

export function favoritesLoad(): Promise<unknown> {
  return invoke<unknown>('favorites_load');
}

export function favoritesSave(list: Favorite[]): Promise<void> {
  return saves.run('favorites', () => invoke<void>('favorites_save', { data: list }));
}

export function onFavoritesChanged(cb: (raw: unknown) => void): Promise<UnlistenFn> {
  return listen<unknown>('favorites://changed', (e) => cb(e.payload));
}

export function layoutsLoad(): Promise<unknown> {
  return invoke<unknown>('layouts_load');
}

export function layoutsSave(list: NamedLayout[]): Promise<void> {
  return saves.run('layouts', () => invoke<void>('layouts_save', { data: list }));
}

export function onLayoutsChanged(cb: (raw: unknown) => void): Promise<UnlistenFn> {
  return listen<unknown>('layouts://changed', (e) => cb(e.payload));
}

export function reposLoad(): Promise<unknown> {
  return invoke<unknown>('repos_load');
}

export function reposSave(file: ReposFile): Promise<void> {
  return saves.run('repos', () => invoke<void>('repos_save', { data: file }));
}

export function onReposChanged(cb: (raw: unknown) => void): Promise<UnlistenFn> {
  return listen<unknown>('repos://changed', (e) => cb(e.payload));
}

export function globalPinsLoad(): Promise<unknown> {
  return invoke<unknown>('pins_load');
}

export function globalPinsSave(file: GlobalPinsFile): Promise<void> {
  return saves.run('pins', () => invoke<void>('pins_save', { data: file }));
}

export function onGlobalPinsChanged(cb: (raw: unknown) => void): Promise<UnlistenFn> {
  return listen<unknown>('pins://changed', (e) => cb(e.payload));
}

export function scratchSave(id: string, text: string): Promise<void> {
  return saves.run(`scratch:${id}`, () => invoke<void>('scratch_save', { id, text }));
}

/** An empty string when the pad's file is missing. */
export function scratchLoad(id: string): Promise<string> {
  return invoke<string>('scratch_load', { id });
}

export function scratchDelete(id: string): Promise<void> {
  return invoke<void>('scratch_delete', { id });
}

/** Opens the native save dialog; resolves to the chosen path, or null when cancelled. */
export function scratchSaveAs(text: string): Promise<string | null> {
  return invoke<string | null>('scratch_save_as', { text });
}

/** One terminal's serialized scrollback. */
export interface ScrollbackEntry {
  id: string;
  text: string;
}

/** Saves every entry and deletes any saved scrollback not among them. */
export function scrollbackSaveAll(entries: ScrollbackEntry[]): Promise<void> {
  return invoke<void>('scrollback_save_all', { entries });
}

/** Saves one terminal's scrollback, leaving the others as they are. */
export function scrollbackSave(entry: ScrollbackEntry): Promise<void> {
  return saves.run(`scrollback:${entry.id}`, () =>
    invoke<void>('scrollback_save', { id: entry.id, text: entry.text }),
  );
}

/** An empty string when the terminal has no saved scrollback. */
export function scrollbackLoad(id: string): Promise<string> {
  return invoke<string>('scrollback_load', { id });
}

export function onPtyActivity(cb: (list: PtyActivity[]) => void): Promise<UnlistenFn> {
  return listen<PtyActivity[]>('pty://activity', (e) => cb(e.payload));
}
