import { expect, test } from 'bun:test';
import { nativePreview, videoExtensions } from './native-preview';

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

test('native video policies match the Host extensions on all four platforms', async () => {
  const source = (path: string) => Bun.file(new URL('../../../../' + path, import.meta.url)).text();
  const apple = await source('packages/actrium-platform/apple/ActriumCore/Sources/ActriumCore/GuestVideo.swift');
  const windows = await source('windows/src/ActrFileReferences.cs');
  const android = await source('android/android/app/src/main/java/io/actrium/app/home/GuestFileImportController.kt');
  const expected = [...videoExtensions].sort();
  const formats = (input: string, pattern: RegExp) =>
    [...input.matchAll(pattern)].map(match => match[1]).sort();
  expect(formats(apple.split('func supports')[1].split('.contains')[0], /"([a-z0-9]+)"/g)).toEqual(expected);
  expect(formats(windows.split('bool IsVideoDocument')[1].split(';')[0], /"\.([a-z0-9]+)"/g)).toEqual(expected);
  expect(formats(android, /"([a-z0-9]+)" to "video\//g)).toEqual(expected);
});
