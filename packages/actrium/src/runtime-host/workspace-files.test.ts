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

test('workspace basenames follow the native reserved stem rules', () => {
  const parse = fs.write.schema!.parseInput!;
  for (const name of ['CON.txt', 'prn', 'Aux .csv', 'NUL.tar.gz', 'COM1', 'lpt9.md', 'a\x7fb']) {
    expect(() => parse({ name, content: '' })).toThrow('Invalid workspace file name');
  }
  for (const name of ['console.txt', 'com10', 'LPT0.md', 'foo.con']) {
    expect(parse({ name, content: '' })).toEqual({ name, content: '' });
  }
});

test('text requests fit both the inner UTF-8 limit and the escaped bridge payload', async () => {
  const { encodeStoredFileRequest } = await import('./contract');
  const write = (content: string) => ({ action: 'writeText', name: 'quotes.csv', content });
  const limit = 360_000 - JSON.stringify(write('')).length;
  const request = write('a'.repeat(limit));
  expect(encodeStoredFileRequest(fileId, request)).toBe(JSON.stringify({ key: fileId, value: JSON.stringify(request) }));
  for (const text of ['a'.repeat(limit + 1), '\u{1f408}'.repeat(90_000), '"'.repeat(175_000), '\n'.repeat(175_000)]) {
    expect(() => encodeStoredFileRequest(fileId, write(text))).toThrow('too large');
  }
  const edit = { action: 'editText', fileId, oldString: 'a', newString: '\\'.repeat(175_000) };
  expect(() => encodeStoredFileRequest('', edit)).toThrow('too large');
});

test('line insertion requires one valid location and cannot also replace text', () => {
  const parse = fs.edit.schema!.parseInput!;
  const input = { fileId, newString: '123123', insertAt: 'end' };
  for (const insertAt of ['start', 'end', 8192] as const) {
    expect(parse({ ...input, insertAt })).toEqual({ ...input, insertAt });
  }
  for (const insertAt of [0, -1, 1.5, 'middle', null]) {
    expect(() => parse({ ...input, insertAt })).toThrow();
  }
  for (const extra of [{ oldString: 'a' }, { replaceAll: true }, { newString: '' }]) {
    expect(() => parse({ ...input, ...extra })).toThrow();
  }
});

test('original edit and write results preserve the version for subsequent reads', () => {
  const version = '12345678-1234-1234-1234-123456789def';
  const file = { fileId, name: 'a.txt', size: 2, type: 'text/plain', version };
  expect(fs.write.schema!.parseOutput!(file)).toEqual(file);
  const edited = { ...file, replacements: 1 };
  expect(fs.edit.schema!.parseOutput!(edited)).toEqual(edited);
  const read = contract.hostModules['host:file-import'].read.schema!.parseInput!;
  const input = { fileId, offset: 1, version };
  expect(read(input)).toEqual(input);
  expect(() => read({ ...input, version: '' })).toThrow();
});

test('read results report the version they were served at', () => {
  const parse = contract.hostModules['host:file-import'].read.schema!.parseOutput!;
  const version = '12345678-1234-1234-1234-123456789def';
  expect(parse({ base64: 'YQ==', version })).toEqual({ base64: 'YQ==', version });
  expect(parse({ base64: '' })).toEqual({ base64: '' });
  for (const invalid of ['YQ==', { base64: 'YQ==', version: '' }, { base64: 'not base64' }, { version }]) {
    expect(() => parse(invalid)).toThrow();
  }
});
