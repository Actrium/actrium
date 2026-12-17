import { createContext, runInContext } from 'node:vm';
import { GUEST_BUNDLE_CODE } from '../guest/build/bundle';
import { expect, test } from 'bun:test';
import { createFileSaver, type ExportRequest } from './file-export';
import { File } from './selected-file';

test('references never read the file into the guest', async () => {
  const calls: ExportRequest[] = [];
  const save = createFileSaver(async input => { calls.push(input); return { saved: true }; });
  await save(new File({ name: 'a.pdf', size: 1e9, type: '', fileId: 'id' }, {
    read: async () => { throw Error('unexpected read'); }, release: async () => {},
  }));
  expect(calls).toEqual([{ action: 'reference', fileId: 'id' }]);
});

test('generated content crosses the bridge in ordered bounded chunks', async () => {
  let offset = 0;
  const save = createFileSaver(async input => {
    if (input.action === 'write') {
      expect(input.offset).toBe(offset);
      const bytes = Buffer.from(input.base64, 'base64');
      expect(bytes.length).toBeLessThanOrEqual(262144);
      offset += bytes.length;
    } else {
      expect(input.action).toBe('finish');
    }
    return { saved: false };
  });
  expect(await save({ name: 'large', data: new Uint8Array(8 * 1024 * 1024 + 1) })).toEqual({ saved: false });
  expect(offset).toBe(8388609);
});

test('write failures abort and do not finish', async () => {
  const actions: string[] = [];
  const save = createFileSaver(async input => {
    actions.push(input.action);
    if (input.action === 'write') throw Error('full');
    return { saved: false };
  });
  await expect(save({ name: 'a', data: 'abc' })).rejects.toThrow('full');
  expect(actions).toEqual(['write', 'abort']);
});

test('injected saver handles empty files and UTF-8 without a platform encoder', async () => {
  const context = createContext({ setTimeout, clearTimeout });
  runInContext(GUEST_BUNDLE_CODE, context);
  const output = await runInContext(`(async () => {
    const calls = [];
    const save = KeelGuest.createFileSaver(async input => { calls.push(input); return {saved:true}; });
    await save({ name: 'empty', data: '' });
    await save({ name: 'text', data: '\\u4e2d' });
    return calls;
  })()`, context);
  expect(output.map((item: ExportRequest) => item.action)).toEqual(['finish', 'write', 'finish']);
  expect(output[1].base64).toBe('5Lit');
  expect(output[2].offset).toBe(3);
});
