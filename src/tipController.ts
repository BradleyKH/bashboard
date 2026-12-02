// Startup tips (docs/design/app.md section 4.34): which tip the card shows, and remembering it so
// the next launch moves on to the one after.
import type { AppState } from './appState';
import { saveSetting } from './settings';
import { TipCard } from './tipCard';
import { availableTips, nextTipIndex, tipParts, type Tip } from './tipsModel';
import { showToast } from './toast';

export interface TipControllerDeps {
  state: AppState;
  /** Saves `state.lastTip` with the rest of the workspace. */
  save: () => void;
}

export class TipController {
  private readonly card: TipCard;
  private tips: Tip[] = [];
  private index = 0;

  constructor(private readonly deps: TipControllerDeps) {
    this.card = new TipCard({
      onPrev: () => this.step(-1),
      onNext: () => this.step(1),
      onClose: () => this.card.hide(),
      onTurnOff: () => this.turnOff(),
    });
  }

  /** At launch: shows the next tip unless `tips.showOnStartup` is off. */
  offer(): void {
    if (this.deps.state.settings.tips.showOnStartup) this.show();
  }

  /** Shows the tip after the last one shown, whatever the setting; the `showTip` action. */
  show(): void {
    this.tips = availableTips(this.deps.state.settings.keybindings);
    if (this.tips.length === 0) return;
    this.index = nextTipIndex(this.tips, this.deps.state.lastTip);
    this.render();
  }

  hide(): void {
    this.card.hide();
  }

  private step(by: number): void {
    const n = this.tips.length;
    if (n === 0) return;
    this.index = (((this.index + by) % n) + n) % n;
    this.render();
  }

  private render(): void {
    const tip = this.tips[this.index];
    this.card.show({
      index: this.index,
      count: this.tips.length,
      parts: tipParts(tip, this.deps.state.settings.keybindings),
    });
    if (this.deps.state.lastTip !== tip.id) {
      this.deps.state.lastTip = tip.id;
      this.deps.save();
    }
  }

  private turnOff(): void {
    this.card.hide();
    saveSetting(['tips', 'showOnStartup'], false)
      .then(() => showToast('Tips are off. Show a tip from the command palette, or turn them back on in Settings.'))
      .catch((err: unknown) => showToast(`Could not save the setting: ${String(err)}`));
  }
}
