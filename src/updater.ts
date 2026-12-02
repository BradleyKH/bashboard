import { invoke } from '@tauri-apps/api/core';
import { check } from '@tauri-apps/plugin-updater';
import { platformOs } from './platform';
import { showToast } from './toast';
import { describeUpdateError, LATEST_RELEASE_URL } from './updateErrorModel';
import { UpdateNotice, type ConfirmFn } from './updateNotice';

export interface CheckForUpdateOptions {
  /** True when the user asked: report "up to date" and failures instead of staying quiet. */
  manual: boolean;
  /** Asks before restarting; main.ts passes its shared ConfirmDialog.open. */
  confirm: ConfirmFn;
}

let notice: UpdateNotice | null = null;

/** Whether the update banner is up, which the startup tip waits behind (docs/design/app.md section 4.34). */
export function updateNoticeShown(): boolean {
  return notice !== null;
}

/** Checks for a newer release and offers it in a banner (docs/design/app.md section 3.16). */
export async function checkForUpdate(opts: CheckForUpdateOptions): Promise<void> {
  // The updater has no installed bundle to replace under `pnpm tauri dev`.
  if (import.meta.env.DEV) {
    if (opts.manual) showToast('Updates are off in a dev build');
    return;
  }
  if (notice) return;
  try {
    // An Arch package install checks its own entry and installs with pacman (pacman_update.rs).
    const target = await invoke<string | null>('update_target').catch(() => null);
    const update = await check(target ? { target } : undefined);
    if (!update) {
      if (opts.manual) showToast('Bashboard is up to date');
      return;
    }
    if (notice) return;
    notice = new UpdateNotice(update, opts.confirm, target !== null, () => {
      notice = null;
    });
    notice.show();
  } catch (err) {
    if (!opts.manual) {
      console.warn('update check failed:', err);
      return;
    }
    const view = describeUpdateError(err, 'check', platformOs());
    const download = {
      label: 'Download',
      run: () => void invoke('open_url', { url: LATEST_RELEASE_URL }).catch((e: unknown) => console.warn('open_url failed', e)),
    };
    showToast(view.message, 10000, view.offerDownload ? download : undefined);
  }
}
