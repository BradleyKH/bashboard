import { attachContextMenu } from './contextMenu';
import type { MenuEntry } from './contextMenuModel';
import type { GitCommit } from './gitApi';
import { relativeTime, shortHash } from './gitModel';

export interface GitLogListOptions {
  /** A commit row was clicked; the caller shows its diff. */
  onSelect: (hash: string) => void;
  /** Right-click (or the Menu key) on a commit row; the menu never changes the selection. */
  menuItems?: (commit: GitCommit) => MenuEntry[];
  /** The file-history chip was clicked; the caller goes back to the full log. */
  onClearFilter?: () => void;
}

/** "Recent commits" (docs/design/git.md section 4.13). */
export class GitLogList {
  readonly el: HTMLElement;
  private readonly list: HTMLElement;
  private commits: GitCommit[] = [];
  private selectedHash: string | null = null;
  private readonly chip: HTMLButtonElement;
  private filtered = false;

  constructor(private readonly opts: GitLogListOptions) {
    this.el = document.createElement('div');
    this.el.className = 'git-log';
    const head = document.createElement('div');
    head.className = 'git-section-head';
    const title = document.createElement('span');
    title.className = 'git-section-title';
    title.textContent = 'Recent commits';
    this.chip = document.createElement('button');
    this.chip.type = 'button';
    this.chip.className = 'git-log-filter';
    this.chip.hidden = true;
    this.chip.addEventListener('click', () => this.opts.onClearFilter?.());
    head.append(title, this.chip);
    this.list = document.createElement('div');
    this.list.className = 'git-rows';
    this.list.setAttribute('role', 'listbox');
    this.el.append(head, this.list);
    this.render();

    attachContextMenu(this.list, (e, keyboard) => {
      const { menuItems } = this.opts;
      if (!menuItems) return null;
      const origin = e.target instanceof Element ? e.target.closest<HTMLElement>('.git-commit-row') : null;
      const el = origin ?? (keyboard ? this.selectedEl() : null);
      const commit = this.commits.find((c) => c.hash === el?.dataset.hash);
      if (!el || !commit) return null;
      return { entries: menuItems(commit), target: el };
    });
  }

  /** Replaces the commits (newest first); relative times are computed at this call. */
  setCommits(commits: readonly GitCommit[]): void {
    this.commits = [...commits];
    this.render();
  }

  /** Shows the chip naming the file whose history the commits are, or hides it for the full log. */
  setFilter(path: string | null): void {
    this.filtered = path !== null;
    this.chip.hidden = path === null;
    this.chip.replaceChildren();
    if (path !== null) {
      const name = document.createElement('span');
      name.className = 'git-log-filter-path';
      name.textContent = path;
      const close = document.createElement('span');
      close.className = 'git-log-filter-x';
      close.textContent = '×';
      close.setAttribute('aria-hidden', 'true');
      this.chip.append(name, close);
      this.chip.title = `History of ${path}. Click to show the full log`;
      this.chip.setAttribute('aria-label', `Clear the file history filter on ${path}`);
    }
    this.render();
  }

  /** Highlights a commit and scrolls it into view, without firing `onSelect`. */
  reveal(hash: string): void {
    this.select(hash);
    this.selectedEl()?.scrollIntoView({ block: 'nearest' });
  }

  /** Highlights a commit without firing `onSelect`; null clears. */
  select(hash: string | null): void {
    this.selectedHash = hash;
    this.render();
  }

  private selectedEl(): HTMLElement | null {
    for (const child of this.list.children) {
      if (child instanceof HTMLElement && child.dataset.hash === this.selectedHash) return child;
    }
    return null;
  }

  private render(): void {
    if (this.commits.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'git-empty';
      empty.textContent = this.filtered ? 'No commits touch this file' : 'No commits yet';
      this.list.replaceChildren(empty);
      return;
    }
    const now = Date.now();
    this.list.replaceChildren(...this.commits.map((c) => this.renderRow(c, now)));
  }

  private renderRow(c: GitCommit, now: number): HTMLElement {
    const el = document.createElement('div');
    el.className = 'git-row git-commit-row';
    if (c.hash === this.selectedHash) el.classList.add('selected');
    el.setAttribute('role', 'option');
    el.dataset.hash = c.hash;
    el.addEventListener('click', () => {
      this.selectedHash = c.hash;
      this.render();
      this.opts.onSelect(c.hash);
    });

    const subject = document.createElement('span');
    subject.className = 'git-row-path';
    subject.textContent = c.subject;
    subject.title = c.subject;

    const meta = document.createElement('span');
    meta.className = 'git-row-meta';
    meta.textContent = `${shortHash(c.hash)} · ${relativeTime(c.time, now)}`;

    el.append(subject);
    if (!c.pushed) {
      const mark = document.createElement('span');
      mark.className = 'git-unpushed';
      mark.textContent = 'unpushed';
      mark.title = 'No remote-tracking branch contains this commit';
      el.append(mark);
    }
    el.append(meta);
    return el;
  }
}
