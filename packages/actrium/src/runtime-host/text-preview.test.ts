import { expect, test } from 'bun:test';
import { formatJson, textPreview } from './text-preview';
import { createFilePreviewRequests } from './image-asset';

test('data, configuration and log files display their literal source as plain text', () => {
  const text = '# heading\n<value>1</value>\n{"key":42}\n';
  for (const ext of ['TXT', 'CSV', 'tsv', 'xml', 'Yaml', 'yml', 'log', 'jsonl', 'toml', 'ini']) {
    const name = `sample.${ext}`;
    expect(textPreview({ name, text })).toEqual({ name, kind: 'text', text });
  }
});

test('Markdown and JSON retain their renderers and unsupported names are rejected', () => {
  for (const [name, kind] of [['a.md', 'markdown'], ['a.MARKDOWN', 'markdown'], ['a.json', 'json']] as const) {
    expect(textPreview({ name, text: '\uFEFF\u4e2d\u6587\n' })).toEqual({ name, kind, text: '\u4e2d\u6587\n' });
  }
  expect(textPreview({ name: 'empty.txt', text: '' }).text).toBe('');
  for (const value of [null, { name: 'a.md.exe', text: 'a' }, { name: 'a.csv.command', text: 'a' },
    { name: 'a.html', text: 'a' }, { name: 'a.txt', text: 2 }, { name: 'x.json' }]) {
    expect(() => textPreview(value)).toThrow();
  }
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
