import { createUtf8Encoder, encodeBase64 } from '../guest/runtime/reconciler/sandbox-compat';
import { File } from './selected-file';

export type ExportRequest =
  | { action: 'reference'; fileId: string }
  | { action: 'write'; transfer: number; offset: number; base64: string }
  | { action: 'finish'; transfer: number; offset: number; name: string }
  | { action: 'abort'; transfer: number };

let nextTransfer = 0;

/** Await each write before encoding the next chunk. */
export function createFileSaver(send: (request: ExportRequest) => Promise<{ saved: boolean }>) {
  return async (source: File | { name: string; data: string | Uint8Array }) => {
    if (source instanceof File) return send({ action: 'reference', fileId: source.fileId });
    const bytes = typeof source.data === 'string' ? createUtf8Encoder()(source.data) : source.data;
    const transfer = ++nextTransfer;
    try {
      const chunk = 256 * 1024;
      for (let offset = 0; offset < bytes.length; offset += chunk) {
        const base64 = encodeBase64(bytes.subarray(offset, offset + chunk));
        await send({ action: 'write', transfer, offset, base64 });
      }
      return await send({ action: 'finish', transfer, offset: bytes.length, name: source.name });
    } catch (error) {
      try {
        await send({ action: 'abort', transfer });
      } catch (cleanup) {
        throw new Error(
          `File export failed (${String(error)}), cleanup failed (${String(cleanup)})`
        );
      }
      throw error;
    }
  };
}
