import { type ExportRequest, type FileData, sendFile } from './file-export';
import { File, type SelectedFileAccess, type SelectedFileMetadata } from './selected-file';

export type StorageRequest =
  | Exclude<ExportRequest, { action: 'reference' | 'finish' }>
  | (Extract<ExportRequest, { action: 'finish' }> & { type: string });

export type FileStorageHost = {
  save(input: StorageRequest): Promise<SelectedFileMetadata | null>;
  get(input: { fileId: string }): Promise<SelectedFileMetadata>;
  remove(input: { fileId: string }): Promise<void>;
};

export function createFileStorage(host: FileStorageHost, access: SelectedFileAccess) {
  return {
    async save({ name, type, data }: { name: string; type: string; data: FileData }) {
      const metadata = await sendFile(name, data, (request) =>
        host.save(request.action === 'finish' ? { ...request, type } : request)
      );
      if (!metadata) throw new Error('The Host did not return a stored file.');
      return new File(metadata, access);
    },
    async get(fileId: string) {
      return new File(await host.get({ fileId }), access);
    },
    remove(fileId: string) {
      return host.remove({ fileId });
    },
  };
}
