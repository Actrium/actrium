import { expect, test } from 'bun:test';
import { runWithRendererActivity } from './renderer-activity';

test('waits for Host admission and releases only after settlement, including rejection', async () => {
  const events: string[] = [];
  let admit!: (id: string) => void;
  const bridge = {
    begin: (tab: string, key: number) => {
      events.push(`begin ${tab} ${key}`);
      return new Promise<string>((resolve) => { admit = resolve; });
    },
    end: async (tab: string, key: number, token: string) => { events.push(`end ${tab} ${key} ${token}`); },
  };
  const run = runWithRendererActivity(bridge, 'A', 7, () => true);
  const operation = run(async () => { events.push('started'); throw Error('failed'); });
  expect(events).toEqual(['begin A 7']);
  admit('a');
  await expect(operation).rejects.toThrow('failed');
  expect(events).toEqual(['begin A 7', 'started', 'end A 7 a']);
});

test('releases a delayed grant without starting work on a replaced document', async () => {
  const closed: string[] = [];
  const run = runWithRendererActivity({
    begin: async () => 'old',
    end: async (_tab, _key, token) => { closed.push(token); },
  }, 'A', 3, () => false);
  await expect(run(async () => { throw Error('unexpected work'); })).rejects.toThrow('ended');
  expect(closed).toEqual(['old']);
});
