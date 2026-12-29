import { expect, test } from 'bun:test';
import { formatJson, textPreview } from './text-preview';
import { createFilePreviewRequests } from './image-asset';

test('only the four text extensions produce a host text preview', () => {
  for (const [name, kind] of [['a.TXT', 'text'], ['a.md', 'markdown'], ['a.MARKDOWN', 'markdown'], ['a.json', 'json']] as const) {
    expect(textPreview({ name, text: '\uFEFF\u4e2d\u6587\n' })).toEqual({ name, kind, text: '\u4e2d\u6587\n' });
  }
  expect(textPreview({ name: 'empty.txt', text: '' }).text).toBe('');
  for (const value of [null, { name: 'a.md.exe', text: 'a' }, { name: 'a.txt', text: 2 }, { name: 'x.json' }]) {
    expect(() => textPreview(value)).toThrow();
  }
});

test('macOS previews preserve the end of a 1 MiB attachment', () => {
  const text = 'a'.repeat(1024 * 1024 - 7) + '123123\n';
  expect(textPreview({ name: 'large.txt', text }, async () => null).text === text).toBe(true);
});

test('large files require an explicit handoff and are never truncated', () => {
  expect(textPreview({ name: 'x.txt', text: null }).text).toBeNull();
  expect(() => textPreview({ name: 'x.txt', text: 'a'.repeat(65537) })).toThrow();
});

test('formatting preserves duplicate keys, big integers, escapes, and nested values', () => {
  const json = String.raw`{"n":9007199254740993,"n":-1.0e+4,"a":[true,false,null,{},[]],"s":"a\",b"}`;
  const parts = formatJson(json)!;
  expect(parts.map(p => p.text).join('')).toBe(String.raw`{
  "n": 9007199254740993,
  "n": -1.0e+4,
  "a": [
    true,
    false,
    null,
    {},
    []
  ],
  "s": "a\",b"
}`);
  expect(parts.filter(p => p.kind === 'key')).toHaveLength(4);
  expect(parts.find(p => p.kind === 'number')?.text).toBe('9007199254740993');
});

test('invalid or expensive JSON falls back to its original source', () => {
  expect(formatJson('{"oops":}')).toBeNull();
  expect(formatJson('['.repeat(400) + ']'.repeat(400))).toBeNull();
  expect(formatJson(JSON.stringify(Array(20000).fill(0)))).toBeNull();
});

test('releasing an attachment while the native document loads prevents display', async () => {
  const requests = createFilePreviewRequests();
  const shown: string[] = [];
  const pending = requests.open('a', async () => null, (value: string) => shown.push(value), async () => {
    requests.invalidate('a');
    return 'released';
  });
  await pending;
  await requests.open('b', async () => null, (value: string) => shown.push(value), async () => 'current');
  expect(shown).toEqual(['current']);
});

test('macOS accepts at most sixteen 1 MiB pages and checks subsequent replies', async () => {
  const page = { name: 'large.txt', text: 'first', pageCount: 16, version: 'original' };
  const preview = textPreview(page, async index => ({ ...page, text: '\uFEFFpage ' + index }));
  expect(preview.pages?.count).toBe(16);
  expect(await preview.pages!.load(15)).toBe('\uFEFFpage 15');
  await expect(preview.pages!.load(16)).rejects.toThrow();
  expect(() => textPreview({ ...page, pageCount: 17 }, async () => page)).toThrow();
  expect(() => textPreview({ ...page, text: null }, async () => page)).toThrow();
  expect(() => textPreview(page)).toThrow();
  const stale = textPreview(page, async () => ({ ...page, pageCount: 2 }));
  await expect(stale.pages!.load(1)).rejects.toThrow();
});

test('a paged preview stays on the version opened on the first page', async () => {
  const page = { name: 'large.txt', text: 'first', pageCount: 2 };
  const first = { ...page, version: 'original' };
  for (const next of [page, { ...page, version: 'updated' }]) {
    const preview = textPreview(first, async () => next);
    await expect(preview.pages!.load(1)).rejects.toThrow();
  }
  expect(() => textPreview(page, async () => first)).toThrow();
});
