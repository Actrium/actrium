import { expect, spyOn, test } from 'bun:test';
import { Engine } from '../../engine';
import type { SandboxScope } from '../../sandbox';

test.each([
  'destroy',
  'forceDestroy',
] as const)('dispatchers look up live IDs until %s', async (dispose) => {
  const engine = new Engine({ sandbox: 'node-vm', logger: { log() {}, warn() {}, error() {} } });
  try {
    await engine.loadBundle(`
      globalThis.__keel.callbacks.set('fn_4', value => value + 1);
      globalThis.KeelReconciler.invokeCallback = (id, args) => args[0] * 2;
    `);
    const { context } = engine as unknown as { context: SandboxScope };
    const read = spyOn(context, 'extract');
    expect(engine.invokeGuestCallback('fn_4', [1])).toBe(2);
    context.eval("globalThis.__keel.callbacks.set('fn_4', value => value + 10)");
    expect(engine.invokeGuestCallback('fn_4', [1])).toBe(11);
    expect(engine.invokeGuestCallback('fn_a_1', [2])).toBe(4);
    expect(engine.invokeGuestCallback('fn_a_2', [3])).toBe(6);
    expect(read.mock.calls.map(([key]) => key)).toEqual(['__keel', 'KeelReconciler']);
  } finally {
    engine[dispose]();
  }
  expect(engine.invokeGuestCallback('fn_4', [5])).toBeUndefined();
  expect(engine.invokeGuestCallback('fn_a_1', [2])).toBeUndefined();
});
