import { expect, test } from 'bun:test';
import { createHostModuleDispatch } from 'keel/contract';
import { contract, type FileImportPickOutput } from './contract';
import { createHostModules } from './host-modules';

const defaults = {
  hasServiceCapability: false,
  hasServiceOnCapability: false,
  callActr: async () => { throw Error('Unexpected service request'); },
  authorizeCapability: async () => {},
  writeClipboardText: async () => {},
};

test('retained originals restore in another runtime and keep original edit routing', async () => {
  const fileId = '10203040-1020-4030-b010-102030405060';
  const file = { fileId, name: 'note.txt', type: 'text/plain', size: 3, version: fileId };
  const actions: string[] = [];
  const runtime = () => createHostModuleDispatch(contract, createHostModules({
    ...defaults,
    pickFiles: async () => ({ files: [file] }),
    storedFile: async (_, input) => {
      const { action, reference } = input as { action: string; reference?: boolean };
      actions.push(action);
      if (action === 'writeText') expect(reference).toBe(true);
      return file;
    },
  }));
  const picked = await runtime()['host:file-import'].pick({ reference: true, persist: true }) as FileImportPickOutput;
  expect(picked.files[0]).toMatchObject({ persistent: true });
  const next = runtime();
  expect(await next['host:file-storage'].get({ fileId, reference: true })).toMatchObject({ persistent: true });
  await next['host:fs'].write({ fileId, content: 'new' });
  await next['host:file-storage'].remove({ fileId, reference: true });
  expect(actions).toEqual(['retain', 'restore', 'writeText', 'refresh', 'forget']);
});

test('missing permission prevents restore and an unavailable grant keeps a pick temporary', async () => {
  const fileId = 'a1111111-aaaa-4bbb-8ccc-000000000001';
  const file = { fileId, name: 'temp.txt', type: 'text/plain', size: 2 };
  const actions: string[] = [];
  let denied = false;
  const modules = createHostModules({
    ...defaults,
    authorizeCapability: async capability => {
      if (denied && capability === 'host:file-import.pick') throw Error('Denied');
    },
    pickFiles: async () => ({ files: [file] }),
    report: () => 'reported',
    storedFile: async (_, request) => {
      actions.push((request as { action: string }).action);
      throw Error('Unavailable');
    },
  });
  expect(await modules['host:file-import'].pick({ reference: true })).toEqual({ files: [file] });
  expect(actions).toEqual([]);
  expect(await modules['host:file-import'].pick({ reference: true, persist: true })).toEqual({ files: [file] });
  denied = true;
  await expect(modules['host:file-storage'].get({ fileId, reference: true })).rejects.toThrow('Denied');
  expect(actions).toEqual(['retain']);
});
