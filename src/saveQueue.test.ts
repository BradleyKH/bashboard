import { describe, expect, it } from 'vitest';
import { SaveQueue } from './saveQueue';

function deferred(): { promise: Promise<void>; resolve: () => void; reject: (e: unknown) => void } {
  let resolve!: () => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<void>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe('SaveQueue', () => {
  it('starts a task for a key only after the one before it settles', async () => {
    const q = new SaveQueue();
    const order: string[] = [];
    const first = deferred();
    const a = q.run('f', async () => {
      order.push('a start');
      await first.promise;
      order.push('a end');
    });
    const b = q.run('f', async () => {
      order.push('b');
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(order).toEqual(['a start']);
    first.resolve();
    await Promise.all([a, b]);
    expect(order).toEqual(['a start', 'a end', 'b']);
  });

  it('keeps going after a failed task and still reports the failure to its caller', async () => {
    const q = new SaveQueue();
    const failed = q.run('f', () => Promise.reject(new Error('disk full')));
    const next = q.run('f', () => Promise.resolve(2));
    await expect(failed).rejects.toThrow('disk full');
    await expect(next).resolves.toBe(2);
  });

  it('runs different keys independently', async () => {
    const q = new SaveQueue();
    const blocked = deferred();
    const slow = q.run('a', () => blocked.promise);
    await expect(q.run('b', () => Promise.resolve('done'))).resolves.toBe('done');
    blocked.resolve();
    await slow;
  });
});
