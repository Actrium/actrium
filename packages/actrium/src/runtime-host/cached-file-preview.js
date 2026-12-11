import { decodeBase64, encodeBase64 } from './base64';
import { FILE_READ_CHUNK_BYTES } from './contract';

const MAX_CACHED_PREVIEW_BYTES = 7 * 1024 * 1024;

function hasBytes(bytes, signature, offset = 0) {
  return signature.every((value, index) => bytes[offset + index] === value);
}

function cachedImageMediaType(bytes) {
  if (hasBytes(bytes, [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) return 'image/png';
  if (hasBytes(bytes, [0xff, 0xd8, 0xff])) return 'image/jpeg';
  if (hasBytes(bytes, [0x47, 0x49, 0x46, 0x38])) return 'image/gif';
  if (hasBytes(bytes, [0x52, 0x49, 0x46, 0x46]) && hasBytes(bytes, [0x57, 0x45, 0x42, 0x50], 8)) {
    return 'image/webp';
  }
  if (hasBytes(bytes, [0x42, 0x4d])) return 'image/bmp';
  if (hasBytes(bytes, [0x49, 0x49, 0x2a, 0x00]) || hasBytes(bytes, [0x4d, 0x4d, 0x00, 0x2a])) {
    return 'image/tiff';
  }
  if (hasBytes(bytes, [0x66, 0x74, 0x79, 0x70], 4)) {
    const brand = String.fromCharCode(...bytes.subarray(8, 12));
    if (['heic', 'heix', 'hevc', 'hevx'].includes(brand)) return 'image/heic';
    if (['heim', 'heis', 'hevm', 'hevs', 'mif1', 'msf1'].includes(brand)) return 'image/heif';
    if (['avif', 'avis'].includes(brand)) return 'image/avif';
  }
  return null;
}

/** Reads a cached attachment without concatenating padded base64 chunks. */
export async function readCachedImage(fileId, readFile) {
  const chunks = [];
  let offset = 0;
  let total = 0;
  while (true) {
    const encoded = await readFile({ fileId, offset });
    if (typeof encoded !== 'string') throw new Error('The selected file returned an invalid read chunk.');
    const bytes = decodeBase64(encoded);
    if (bytes.length > FILE_READ_CHUNK_BYTES) throw new Error('The selected file read chunk is too large.');
    if (bytes.length === 0) break;
    total += bytes.length;
    if (total > MAX_CACHED_PREVIEW_BYTES) throw new Error('The image exceeds the 7 MiB preview limit.');
    chunks.push(bytes);
    offset += bytes.length;
    if (bytes.length < FILE_READ_CHUNK_BYTES) break;
  }
  const bytes = new Uint8Array(total);
  let position = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, position);
    position += chunk.length;
  }
  const mediaType = cachedImageMediaType(bytes);
  if (!mediaType) throw new Error('The selected file cannot be displayed as an image.');
  return `data:${mediaType};base64,${encodeBase64(bytes)}`;
}
