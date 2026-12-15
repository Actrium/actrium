import { expect, test } from 'bun:test';
import { nativePreview } from './native-preview';

test('only supported video extensions and macOS Office files request a native surface', async () => {
  const calls: unknown[] = [];
  const update = async (value: unknown) => { calls.push(value); };
  const external = async () => {};
  for (const ext of ['MP4', 'mov', 'm4v', 'webm', 'mkv', 'avi', 'mpeg', 'mpg', '3gp']) {
    expect(nativePreview('id', 'clip.' + ext, false, update, external)?.kind).toBe('video');
  }
  for (const name of ['a.docx', 'a.mp4.exe', 'audio.mp3', 'a.pdf', 'image.png', 'a.m3u8', 'unknown']) {
    expect(nativePreview('id', name, false, update, external)).toBeUndefined();
  }
  expect(nativePreview('id', 'a.docx', true, update, external)?.kind).toBe('office');
  const clip = nativePreview('id', 'movie.mp4', false, update, external)!;
  await clip.place(12, 52);
  await clip.place(12, null);
  expect(calls).toEqual([{ session: 12, top: 52 }, { session: 12 }]);
});
