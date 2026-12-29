import { createUtf8Decoder, decodeBase64 } from '../guest/runtime/reconciler/sandbox-compat';
import type { FileImageSource } from '../shared/style-types';

export type SelectedFileMetadata = {
  fileId: string;
  version?: string;
  name: string;
  size: number;
  type: string;
};

/** One bounded chunk and the version it was served from, when the Host reports one. */
export type SelectedFileChunk = { base64: string; version?: string };

export type SelectedFileAccess = {
  /**
   * Fetch one bounded chunk starting at the given byte offset. Omitting the
   * version reads the latest content; passing one pins the snapshot.
   */
  read(input: { fileId: string; offset: number; version?: string }): Promise<SelectedFileChunk>;
  openPreview?(input: { fileId: string; reference: true }): Promise<void>;
  release(input: { fileId: string; reference: true }): Promise<void>;
};

function isFileChanged(error: unknown): error is { code: 'file-changed'; version?: string } {
  return typeof error === 'object' && error !== null &&
    (error as { code?: unknown }).code === 'file-changed';
}

// The Host can only say "this version is gone". A stream knows the change
// happened between its own chunks, so it reports the stricter condition.
function changedDuringRead(version: string | undefined): Error {
  return Object.assign(new Error('The selected file changed during the read.'), {
    name: 'SelectedFileChangedError',
    code: 'file-changed-during-read',
  }, version === undefined ? {} : { version });
}

export type FilePickerOptions = {
  source?: 'files' | 'photos';
  accept?: string[];
  multiple?: boolean;
};

export function createFilePicker(
  pick: (
    options: FilePickerOptions & { reference: true }
  ) => Promise<{ files: SelectedFileMetadata[] }>,
  access: SelectedFileAccess
) {
  return async (options: FilePickerOptions = {}): Promise<{ files: File[] }> => {
    const { files } = await pick({ ...options, reference: true });
    return { files: files.map((metadata) => new File(metadata, access)) };
  };
}

/** A picker result backed by the platform Host for the lifetime of the document. */
export class File {
  /** Maximum file size that arrayBuffer() or text() can materialize. */
  static readonly maxBufferBytes = 32 * 1024 * 1024;

  readonly fileId: string;
  readonly version?: string;
  readonly name: string;
  readonly size: number;
  readonly type: string;
  readonly #access: SelectedFileAccess;

  constructor(metadata: SelectedFileMetadata, access: SelectedFileAccess) {
    this.fileId = metadata.fileId;
    this.version = metadata.version;
    this.name = metadata.name;
    this.size = metadata.size;
    this.type = metadata.type;
    this.#access = access;
    Object.freeze(this);
  }

  get imageSource(): FileImageSource {
    return { fileId: this.fileId, variant: 'image' };
  }
  get thumbnailSource(): FileImageSource {
    return { fileId: this.fileId, variant: 'thumbnail' };
  }

  /** Issue one Host read per chunk, when the consumer advances the iterator. */
  async *stream(): AsyncGenerator<Uint8Array, void> {
    // Pin the version of the first chunk so a save cannot be mixed into a
    // multi-chunk read. An unversioned first read still asks for the latest.
    let version = this.version;
    for (let offset = 0; offset < this.size; ) {
      let chunk: Uint8Array;
      try {
        const result = await this.#access.read({
          fileId: this.fileId, offset, ...(version === undefined ? {} : { version }),
        });
        chunk = decodeBase64(result.base64);
        version ??= result.version;
      } catch (error) {
        if (offset > 0 && isFileChanged(error)) throw changedDuringRead(error.version);
        throw error;
      }
      if (chunk.byteLength === 0 || chunk.byteLength > this.size - offset) {
        throw new Error('The selected file changed during the read.');
      }
      offset += chunk.byteLength;
      yield chunk;
    }
  }

  /** Combine successive stream reads into one buffer, up to File.maxBufferBytes. */
  async arrayBuffer(): Promise<ArrayBuffer> {
    if (this.size > File.maxBufferBytes)
      throw new RangeError('Use file.stream() for reads over 32 MiB.');
    const data = new Uint8Array(this.size);
    let offset = 0;
    for await (const chunk of this.stream()) {
      data.set(chunk, offset);
      offset += chunk.byteLength;
    }
    return data.buffer;
  }

  /** Decode a complete UTF-8 buffer with the same size limit as arrayBuffer(). */
  async text(): Promise<string> {
    return createUtf8Decoder()(new Uint8Array(await this.arrayBuffer()));
  }

  async preview(): Promise<void> {
    if (!this.#access.openPreview) throw new Error('File preview is unavailable.');
    await this.#access.openPreview({ fileId: this.fileId, reference: true });
  }

  async release(): Promise<void> {
    await this.#access.release({ fileId: this.fileId, reference: true });
  }
}
