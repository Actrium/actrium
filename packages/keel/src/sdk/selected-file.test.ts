import { expect, test } from 'bun:test';
import { createContext, runInContext } from 'node:vm';
import { GUEST_BUNDLE_CODE } from '../guest/build/bundle';
import { encodeBase64 } from '../guest/runtime/reconciler/sandbox-compat';
import { File, createFilePicker } from './selected-file';

test('the SDK exposes the complete-read limit while streaming remains pull-based', async () => {
  const offsets: number[] = [];
  const file = new File({ fileId: 'file', name: 'large.txt', size: 33 * 1024 * 1024, type: 'text/plain' }, {
    read: async ({ offset }) => { offsets.push(offset); return { base64: 'QQ==' }; },
    release: async () => {},
  });
  expect(File.maxBufferBytes).toBe(32 * 1024 * 1024);
  await expect(file.arrayBuffer()).rejects.toThrow(RangeError);
  await expect(file.text()).rejects.toThrow(RangeError);
  expect(offsets).toEqual([]);
  const reader = file.stream();
  expect((await reader.next()).value).toEqual(Uint8Array.of(65));
  expect(offsets).toEqual([0]);
  expect((await reader.next()).value).toEqual(Uint8Array.of(65));
  expect(offsets).toEqual([0, 1]);
  await reader.return();
});

test('selected files are lazy and combine consecutive chunks for complete reads', async () => {
  const metadata = { fileId: 'file', name: 'example.txt', size: 4, type: 'text/plain' };
  const bytes = new Uint8Array([0xe4, 0xb8, 0xad, 0x21]);
  const offsets: number[] = [];
  const pick = createFilePicker(async (input) => {
    expect(input).toEqual({ multiple: true, reference: true });
    return { files: [metadata] };
  }, {
    read: async ({ fileId, offset }) => {
      expect(fileId).toBe(metadata.fileId);
      offsets.push(offset);
      return { base64: encodeBase64(bytes.subarray(offset, offset + 2)) };
    },
    release: async (input) => { expect(input).toEqual({ fileId: metadata.fileId, reference: true }); },
  });
  const { files: [file] } = await pick({ multiple: true });
  expect(offsets).toEqual([]);
  for await (const block of file.stream()) {
    expect(block).toEqual(bytes.subarray(0, 2));
    break;
  }
  expect(offsets).toEqual([0]);
  expect(await file.text()).toBe('\u4e2d!');
  expect(new Uint8Array(await file.arrayBuffer())).toEqual(bytes);
  expect(offsets).toEqual([0, 0, 2, 0, 2]);
  await file.release();
});

test('the injected Guest runtime includes the file picker and supports streamed File reads', async () => {
  const context = createContext({ setTimeout, clearTimeout });
  runInContext(GUEST_BUNDLE_CODE, context);
  const result = runInContext(`
    (async function () {
      let preview;
      const pick = KeelGuest.createFilePicker(async function () {
        return { files: [{ fileId: 'file', version: 'saved', name: 'case.txt', size: 2, type: 'text/plain' }] };
      }, {
        read: async function (input) {
          if (input.version !== 'saved') throw new Error('Missing version');
          return { base64: input.offset === 0 ? 'QQ==' : 'Qg==' };
        },
        release: async function () {},
        openPreview: async function (input) { preview = input; },
      });
      const { files } = await pick();
      await files[0].preview();
      return [await files[0].text(), preview];
    })()
  `, context);
  expect(await result).toEqual(['AB', { fileId: 'file', reference: true }]);
});

test('preview delegates only the selected reference and requires a preview adapter', async () => {
  const metadata = { fileId: 'id', name: 'report.docx', size: 5, type: '' };
  const access = { read: async () => { throw Error('unexpected read'); }, release: async () => {} };
  const calls: unknown[] = [];
  const file = new File(metadata, { ...access, openPreview: async input => { calls.push(input); } });
  await file.preview();
  expect(calls).toEqual([{ fileId: 'id', reference: true }]);
  await expect(new File(metadata, access).preview()).rejects.toThrow('unavailable');
});

test('a saved File sends its version on every read and stops when it changes', async () => {
  const metadata = { fileId: 'id', name: 'a.txt', size: 2, type: 'text/plain', version: 'v2' };
  let current = metadata.version;
  const file = new File(metadata, {
    read: async ({ version }) => {
      if (version !== current) throw new Error('File changed');
      return { base64: 'QQ==' };
    },
    release: async () => {},
  });
  expect(await file.text()).toBe('AA');
  const stream = file.stream();
  expect((await stream.next()).value).toEqual(Uint8Array.of(65));
  current = 'v3';
  await expect(stream.next()).rejects.toThrow('File changed');
  await expect(file.arrayBuffer()).rejects.toThrow('File changed');
  await expect(file.text()).rejects.toThrow('File changed');
});

test('an unversioned stream pins its first chunk and reports a mid-read save', async () => {
  const versions: (string | undefined)[] = [];
  let current = 'v1';
  const file = new File({ fileId: 'id', name: 'a.txt', size: 2, type: 'text/plain' }, {
    read: async ({ version }) => {
      versions.push(version);
      if (version !== undefined && version !== current) {
        throw Object.assign(new Error('The selected file changed during the read.'), {
          code: 'file-changed', version: current,
        });
      }
      return { base64: 'QQ==', version: current };
    },
    release: async () => {},
  });
  const stream = file.stream();
  expect((await stream.next()).value).toEqual(Uint8Array.of(65));
  expect(versions).toEqual([undefined]);
  current = 'v2';
  const error = await stream.next().then(() => undefined, (failure: unknown) => failure);
  expect(error).toMatchObject({ code: 'file-changed-during-read', version: 'v2' });
  expect(versions).toEqual([undefined, 'v1']);
  // Retrying from the start reads the latest content and learns its version.
  expect(await file.text()).toBe('AA');
});

test('a stale File version fails before any chunk without a mid-read code', async () => {
  const failure = Object.assign(new Error('The selected file changed during the read.'), {
    code: 'file-changed', version: 'v3',
  });
  const file = new File({ fileId: 'id', name: 'a.txt', size: 2, type: 'text/plain', version: 'v2' }, {
    read: async () => { throw failure; },
    release: async () => {},
  });
  expect(await file.text().catch((error: unknown) => error)).toBe(failure);
});
