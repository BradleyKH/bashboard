import './tipCard.css';
import type { TourPart } from './helpTour';
import { tourPartsElement } from './tourPartsView';

export interface TipCardCallbacks {
  onPrev(): void;
  onNext(): void;
  /** Hides tips for this session. */
  onClose(): void;
  /** Turns `tips.showOnStartup` off. */
  onTurnOff(): void;
}

export interface TipView {
  index: number;
  count: number;
  parts: TourPart[];
}

/** How long the card stays before it fades, unless the pointer is over it. */
const FADE_AFTER_MS = 30_000;
/** Matches the opacity transition in tipCard.css. */
const FADE_MS = 1_500;

/** The variable the toasts and the update banner add to their offset, so they sit above the card. */
const CORNER_VAR = '--corner-card-height';
const CORNER_GAP_PX = 8;

/**
 * The startup tip card in the bottom right (docs/design/app.md section 4.34). Like the tour card it
 * never takes focus, so typing still reaches the focused pane.
 */
export class TipCard {
  private el: HTMLElement | null = null;
  private resize: ResizeObserver | null = null;
  private fadeTimer: ReturnType<typeof setTimeout> | null = null;
  private goneTimer: ReturnType<typeof setTimeout> | null = null;
  private hovered = false;

  constructor(private readonly callbacks: TipCardCallbacks) {}

  show(view: TipView): void {
    const card = this.mount();
    const header = document.createElement('div');
    header.className = 'tip-card-header';
    const counter = document.createElement('span');
    counter.className = 'tip-card-counter';
    counter.textContent = `Tip · ${view.index + 1} of ${view.count}`;
    const nav = document.createElement('div');
    nav.className = 'tip-card-nav';
    nav.append(
      this.button('‹', 'Previous tip', () => this.callbacks.onPrev()),
      this.button('›', 'Next tip', () => this.callbacks.onNext()),
      this.button('×', 'Close', () => this.callbacks.onClose()),
    );
    header.append(counter, nav);
    const off = this.button("Don't show tips at launch", undefined, () => this.callbacks.onTurnOff());
    off.classList.add('tip-card-off');
    card.replaceChildren(header, tourPartsElement(view.parts), off);
    this.restartFade();
  }

  hide(): void {
    this.clearTimers();
    this.resize?.disconnect();
    this.resize = null;
    this.el?.remove();
    this.el = null;
    document.documentElement.style.removeProperty(CORNER_VAR);
  }

  isShown(): boolean {
    return this.el !== null;
  }

  private mount(): HTMLElement {
    if (this.el) return this.el;
    const el = document.createElement('div');
    el.className = 'tip-card';
    el.setAttribute('role', 'status');
    el.addEventListener('mouseenter', () => {
      this.hovered = true;
      this.clearTimers();
      el.classList.remove('tip-card-fading');
    });
    el.addEventListener('mouseleave', () => {
      this.hovered = false;
      this.restartFade();
    });
    document.body.append(el);
    this.resize = new ResizeObserver(() => {
      document.documentElement.style.setProperty(CORNER_VAR, `${el.offsetHeight + CORNER_GAP_PX}px`);
    });
    this.resize.observe(el);
    this.el = el;
    this.hovered = false;
    return el;
  }

  private restartFade(): void {
    this.clearTimers();
    this.el?.classList.remove('tip-card-fading');
    if (this.hovered) return;
    this.fadeTimer = setTimeout(() => {
      this.el?.classList.add('tip-card-fading');
      this.goneTimer = setTimeout(() => this.callbacks.onClose(), FADE_MS);
    }, FADE_AFTER_MS);
  }

  private clearTimers(): void {
    if (this.fadeTimer !== null) clearTimeout(this.fadeTimer);
    if (this.goneTimer !== null) clearTimeout(this.goneTimer);
    this.fadeTimer = null;
    this.goneTimer = null;
  }

  private button(label: string, title: string | undefined, run: () => void): HTMLButtonElement {
    const b = document.createElement('button');
    b.type = 'button';
    b.tabIndex = -1;
    b.className = 'tip-card-button';
    b.textContent = label;
    if (title) {
      b.title = title;
      b.setAttribute('aria-label', title);
    }
    // A click would otherwise move focus off the pane the user is typing in.
    b.addEventListener('mousedown', (e) => e.preventDefault());
    b.addEventListener('click', run);
    return b;
  }
}
