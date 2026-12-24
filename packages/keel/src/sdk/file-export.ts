import { createUtf8Encoder, encodeBase64 } from '../guest/runtime/reconciler/sandbox-compat';
import { File } from './selected-file';

export type ExportRequest =
  | { action: 'reference'; fileId: string }
  | { action: 'write'; transfer: number; offset: number; base64: string }
  | { action: 'finish'; transfer: number; offset: number; name: string }
  | { action: 'abort'; transfer: number };

let nextTransfer = 0;

export type FileData = string | Uint8Array | AsyncIterable<Uint8Array>;
type WriteRequest = Exclude<ExportRequest, { action: 'reference' }>;

export async function sendFile<T>(
  name: string,
  data: FileData,
  send: (request: WriteRequest) => Promise<T>
): Promise<T> {
  const transfer = ++nextTransfer;
  let offset = 0;
  const limit = 256 * 1024;
  try {
    const source =
      typeof data === 'string'
        ? [createUtf8Encoder()(data)]
        : data instanceof Uint8Array
          ? [data]
          : data;
    for await (const bytes of source) {
      if (!(bytes instanceof Uint8Array)) throw new TypeError('Expected a byte chunk.');
      for (let start = 0; start < bytes.length; start += limit) {
        const part = bytes.subarray(start, start + limit);
        await send({ action: 'write', transfer, offset, base64: encodeBase64(part) });
        offset += part.byteLength;
      }
    }
    return await send({ action: 'finish', transfer, offset, name });
  } catch (error) {
    try {
      await send({ action: 'abort', transfer });
    } catch (cleanup) {
      throw new Error(
        `File transfer failed (${String(error)}), cleanup failed (${String(cleanup)})`
      );
    }
    throw error;
  }
}

export function createFileSaver(send: (request: ExportRequest) => Promise<{ saved: boolean }>) {
  return async (source: File | { name: string; data: FileData }) => {
    if (source instanceof File) return send({ action: 'reference', fileId: source.fileId });
    return sendFile(source.name, source.data, send);
  };
}
