/**
 * Runs tasks that share a key one at a time, in call order. The core writes saved files off its
 * main thread, so two saves of one file sent back to back could otherwise finish out of order and
 * leave the older contents on disk.
 */
export class SaveQueue {
  private readonly tails = new Map<string, Promise<unknown>>();

  run<T>(key: string, task: () => Promise<T>): Promise<T> {
    const prev = this.tails.get(key) ?? Promise.resolve();
    const next = prev.catch(() => undefined).then(task);
    const tail = next.catch(() => undefined);
    this.tails.set(key, tail);
    void tail.then(() => {
      if (this.tails.get(key) === tail) this.tails.delete(key);
    });
    return next;
  }
}
