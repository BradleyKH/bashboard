import { setTextWrap, textWrap, type TextWrapKey } from './textWrapStore';

/**
 * The Wrap button on a code preview's or diff's toolbar: pressed, long lines wrap instead of
 * scrolling sideways. Each flip is saved to workspace.json's `textWrap.<key>`, so the next view of
 * that kind starts there; other open panes keep their own.
 */
export class WrapToggle {
  readonly el: HTMLButtonElement;
  private on: boolean;

  constructor(buttonClass: string, private readonly key: TextWrapKey, private readonly apply: (wrap: boolean) => void) {
    this.on = textWrap(key);
    this.el = document.createElement('button');
    this.el.type = 'button';
    this.el.className = buttonClass ? `${buttonClass} wrap-toggle` : 'wrap-toggle';
    this.el.textContent = 'Wrap';
    this.el.title = 'Wrap long lines';
    this.el.addEventListener('click', () => {
      this.on = !this.on;
      this.sync();
      this.apply(this.on);
      setTextWrap(this.key, this.on);
    });
    this.sync();
  }

  get wrap(): boolean {
    return this.on;
  }

  private sync(): void {
    this.el.setAttribute('aria-pressed', String(this.on));
  }
}
