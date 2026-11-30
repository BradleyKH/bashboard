import type { Action } from './keymap';
import { textFieldOwns } from './textPaneKeys';

/**
 * Whether the window-level fallback (docs/design/keys.md section 4.5) should run a key's
 * workspace action. `offered` is true when something nearer the target already passed this
 * key to the workspace dispatcher; running it again would repeat an action the dispatcher
 * declined. Inside a pane, copy, paste, find, and the other text actions stay with whatever
 * has focus, as they do in the panes' own key handlers.
 */
export function fallbackRuns(action: Action | null, offered: boolean, inPane: boolean): action is Action {
  return action !== null && !offered && !(inPane && textFieldOwns(action));
}
