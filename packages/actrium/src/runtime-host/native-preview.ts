export type PreviewPlacement = { session: number; top?: number };
export type NativePreview = {
  kind: 'office' | 'video';
  name: string;
  fileId: string;
  place(session: number, top: number | null): Promise<void>;
  openExternal(): Promise<void>;
};

export const videoExtensions = ['mp4', 'mov', 'm4v', 'webm', 'mkv', 'avi', 'mpeg', 'mpg', '3gp'] as const;
const videoTypes = new Set<string>(videoExtensions);

// Only the host picker supplies the name. The native host rechecks the reference before mounting.
export function nativePreview(
  fileId: string, name: string, allowOffice: boolean,
  update: (placement: PreviewPlacement) => Promise<void>, openExternal: () => Promise<void>,
): NativePreview | undefined {
  const dot = name.lastIndexOf('.');
  const video = dot >= 0 && videoTypes.has(name.slice(dot + 1).toLowerCase());
  if (!video && !(allowOffice && /\.(docx?|xlsx?|pptx?)$/i.test(name))) return;
  return {
    kind: video ? 'video' : 'office', name, fileId, openExternal,
    place: (session, top) => update(top === null ? { session } : { session, top }),
  };
}
