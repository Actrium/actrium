import { expect, mock, test } from 'bun:test';
import { decodeBase64, encodeBase64 } from './base64';
import { FILE_READ_CHUNK_BYTES } from './contract';
import { readCachedImage } from './cached-file-preview';

function chunkReader(bytes) {
  const offsets = [];
  return {
    offsets,
    read: mock(async ({ offset }) => {
      offsets.push(offset);
      return encodeBase64(bytes.subarray(offset, offset + FILE_READ_CHUNK_BYTES));
    }),
  };
}

test('joins binary chunks before encoding a cached image', async () => {
  const bytes = new Uint8Array(FILE_READ_CHUNK_BYTES + 3);
  bytes.forEach((_, index) => { bytes[index] = index % 251; });
  bytes.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const reader = chunkReader(bytes);

  const uri = await readCachedImage('file-id', reader.read);
  expect(uri).toBe(`data:image/png;base64,${encodeBase64(bytes)}`);
  expect(reader.offsets).toEqual([0, FILE_READ_CHUNK_BYTES]);
});

test('reads an empty chunk at EOF when the image size is chunk-aligned', async () => {
  const bytes = new Uint8Array(FILE_READ_CHUNK_BYTES);
  bytes.set([0xff, 0xd8, 0xff, 0xe0]);
  const reader = chunkReader(bytes);

  await readCachedImage('file-id', reader.read);
  expect(reader.offsets).toEqual([0, FILE_READ_CHUNK_BYTES]);
});

function isoBaseMediaSignature(brand) {
  return [
    0, 0, 0, 24, 0x66, 0x74, 0x79, 0x70,
    ...Array.from(brand, (character) => character.charCodeAt(0)),
    0, 0, 0, 0,
  ];
}

test.each([
  ['image/gif', [0x47, 0x49, 0x46, 0x38, 0x39, 0x61]],
  ['image/webp', [0x52, 0x49, 0x46, 0x46, 4, 0, 0, 0, 0x57, 0x45, 0x42, 0x50]],
  ['image/bmp', [0x42, 0x4d, 0x36, 0, 0, 0]],
  ['image/tiff', [0x49, 0x49, 0x2a, 0x00, 0x08, 0, 0, 0]],
  ['image/tiff', [0x4d, 0x4d, 0x00, 0x2a, 0, 0, 0, 0x08]],
  ['image/heic', isoBaseMediaSignature('heic')],
  ['image/heif', isoBaseMediaSignature('mif1')],
  ['image/avif', isoBaseMediaSignature('avif')],
])('detects %s from the file signature', async (mediaType, signature) => {
  const reader = chunkReader(Uint8Array.from(signature));
  const uri = await readCachedImage('file-id', reader.read);
  expect(uri.startsWith(`data:${mediaType};base64,`)).toBe(true);
});

test('rejects unsupported images and invalid read chunks', async () => {
  const text = chunkReader(new TextEncoder().encode('plain text'));
  await expect(readCachedImage('file-id', text.read)).rejects.toThrow('cannot be displayed');
  await expect(readCachedImage('file-id', async () => null)).rejects.toThrow('invalid read chunk');
  const oversized = encodeBase64(new Uint8Array(FILE_READ_CHUNK_BYTES + 1));
  await expect(readCachedImage('file-id', async () => oversized)).rejects.toThrow('chunk is too large');
});

test('rejects images above the preview byte limit', async () => {
  const chunk = encodeBase64(new Uint8Array(FILE_READ_CHUNK_BYTES));
  let offset = 0;
  const read = async () => {
    offset += FILE_READ_CHUNK_BYTES;
    return chunk;
  };
  await expect(readCachedImage('file-id', read)).rejects.toThrow('7 MiB preview limit');
  expect(offset).toBe(7 * 1024 * 1024 + FILE_READ_CHUNK_BYTES);
  expect(decodeBase64(chunk).length).toBe(FILE_READ_CHUNK_BYTES);
});
