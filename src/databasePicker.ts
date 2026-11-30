import { databaseChoices } from './databasePaneModel';

/**
 * The Database pane's database picker (docs/design/database.md section 4.33), shown on engines
 * with a database list. Its choices come from the schema tree's root, so it costs no query of its
 * own.
 */
export class DatabasePicker {
  readonly element: HTMLSelectElement;
  private names: string[] = [];
  private current: string | null = null;

  constructor(onPick: (name: string) => void) {
    this.element = document.createElement('select');
    this.element.className = 'db-picker db-database-picker';
    this.element.title = 'Database';
    this.element.hidden = true;
    this.element.addEventListener('change', () => {
      const name = this.element.value;
      if (name && name !== this.current) onPick(name);
    });
  }

  /** The server's databases, as the tree's root lists them. */
  setNames(names: string[]): void {
    this.names = names;
    this.render();
  }

  /** The session's database; null hides the picker (not connected, or an engine without a list). */
  setCurrent(name: string | null): void {
    this.current = name;
    this.render();
  }

  /** Puts the selection back to the session's database, after a pick that failed or was refused. */
  revert(): void {
    this.element.value = this.current ?? '';
  }

  clear(): void {
    this.names = [];
    this.current = null;
    this.render();
  }

  private render(): void {
    this.element.hidden = this.current === null;
    const options = databaseChoices(this.names, this.current).map((name) => {
      const o = document.createElement('option');
      o.value = name;
      o.textContent = name;
      return o;
    });
    this.element.replaceChildren(...options);
    this.element.value = this.current ?? '';
  }
}
