import { expect, test } from 'bun:test';
import { createFileStorage } from './file-storage';

test('storage applies backpressure, bounds every write and restores a persistent file', async () => {
  let offset = 0;
  const metadata = { fileId: 'persistent', name: 'a', size: 262145, type: 'text/plain' };
  const storage = createFileStorage({
    async save(input) {
      if (input.action === 'write') {
        expect(input.offset).toBe(offset);
        const length = Buffer.from(input.base64, 'base64').length;
        expect(length).toBeLessThanOrEqual(262144);
        offset += length;
        return null;
      }
      expect(input.action).toBe('finish');
      return metadata;
    },
    async get() { return metadata; }, async remove() {},
  }, { async read() { return 'YQ=='; }, async release() {} });
  async function* source() {
    yield new Uint8Array(262145);
    expect(offset).toBe(262145);
  }
  const file = await storage.save({ name: 'a', type: 'text/plain', data: source() });
  await file.release();
  expect((await storage.get(file.fileId)).imageSource.fileId).toBe('persistent');
});

test('failure after a partial write aborts without committing', async () => {
  const actions: string[] = [];
  const storage = createFileStorage({
    async save(input) { actions.push(input.action); return null; },
    async get() { throw Error('missing'); }, async remove() {},
  }, { async read() { throw Error('missing'); }, async release() {} });
  async function* source() { yield new Uint8Array(1); throw Error('interrupted'); }
  await expect(storage.save({ name: 'a', type: '', data: source() })).rejects.toThrow('interrupted');
  expect(actions).toEqual(['write', 'abort']);
});

test('injected Guest SDK saves a stream without exposing transfer details', async () => {
  const { createContext, runInContext } = await import('node:vm');
  const { GUEST_BUNDLE_CODE } = await import('../guest/build/bundle');
  const context = createContext({ setTimeout, clearTimeout });
  runInContext(GUEST_BUNDLE_CODE, context);
  const id = await runInContext(`(async () => {
    const storage = KeelGuest.createFileStorage({
      async save(request) {
        if (request.action === 'finish' && request.offset === 2) {
          return { name: request.name, type: request.type, fileId: 'saved', size: 2 };
        }
        return null;
      }
    }, {});
    async function* data() { yield new Uint8Array([1]); yield new Uint8Array([2]); }
    return (await storage.save({ name: 'file', type: '', data: data() })).fileId;
  })()`, context);
  expect(id).toBe('saved');
});
