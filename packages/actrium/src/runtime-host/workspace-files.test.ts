import { expect, test } from 'bun:test';
import { contract } from './contract';

const fileId = '12345678-1234-1234-1234-123456789abc';
const fs = contract.hostModules['host:fs'];

test('write targets either a new basename or an existing workspace file', () => {
  const parse = fs.write.schema!.parseInput!;
  for (const input of [{ name: 'notes.md', content: '' }, { fileId, content: 'hello' }]) {
    expect(parse(input)).toEqual(input);
  }
  for (const target of [
    {}, { name: 'a', fileId }, { fileId: 'not-a-file' },
    ...['', '..', '.', 'a/b', 'a\\b', 'a\0b', '  '].map(name => ({ name })),
  ]) {
    expect(() => parse({ ...target, content: 'text' })).toThrow();
  }
  expect(() => parse({ name: 'notes.md', content: 42 })).toThrow();
});

test('edit accepts literal deletion and rejects invalid match parameters', () => {
  const parse = fs.edit.schema!.parseInput!;
  const edit = { fileId, oldString: ' ', newString: '' };
  expect(parse(edit)).toMatchObject(edit);
  for (const invalid of [{ fileId: '' }, { oldString: '' }, { replaceAll: 1 }, { newString: null }]) {
    expect(() => parse({ ...edit, ...invalid })).toThrow();
  }
});

test('workspace methods require the corresponding package declarations', async () => {
  const { createV1CapabilityManifest, writeV1Bundle } = await import('keel/v1');
  const { verifyV1RuntimeGuest } = await import('./v1-guest');
  const linkage = {
    guestEntry: 'workload/guest.js',
    links: [['host:fs', 'write'], ['host:fs', 'edit']] as [string, string][],
  };
  const manifest = JSON.stringify(createV1CapabilityManifest(linkage, contract));
  const script = writeV1Bundle(linkage, 'module.exports = {};');
  expect(verifyV1RuntimeGuest(script, manifest, ['host:fs.write', 'host:fs.edit']).ok).toBe(true);
  expect(verifyV1RuntimeGuest(script, manifest, ['host:file-storage.save']).ok).toBe(false);
  expect(verifyV1RuntimeGuest(script, manifest, ['host:fs.write']).ok).toBe(false);
});
