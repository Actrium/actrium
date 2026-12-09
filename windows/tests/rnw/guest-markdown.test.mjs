import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import test from 'node:test';
import { pathToFileURL } from 'node:url';
import { registerGuestMarkdownExtensions } from '../../rnw/guest-markdown-extensions.mjs';
import { prepareGuestMarkdown } from '../../rnw/guest-markdown-selection.mjs';

const workspace = process.env.ACTRIUM_RNW_TEST_WORKSPACE ?? 'target/windows-rnw-helper-0.81.4';
const require = createRequire(resolve(workspace, 'package.json'));
const MarkdownIt = require('markdown-it');
const { default: fence } = await import(pathToFileURL(require.resolve('markdown-it/lib/rules_block/fence.mjs')));
const parser = new MarkdownIt({ html: false, linkify: false });
registerGuestMarkdownExtensions(parser, fence);

test('recognizes every diagram fence supported on macOS', () => {
  const cases = [
    'echarts', 'vega', 'vega-lite', 'chart', 'chartjs', 'dot', 'graphviz',
    'd2', 'mermaid', 'plantuml',
  ];
  const source = cases.map((engine) => `\`\`\`${engine}\nAlice -> Bob\n\`\`\``).join('\n\n');
  const nodes = parser.parse(source, {}).map((token) => token.meta);
  assert.deepEqual(nodes.map((node) => node.engine), cases);
  assert.ok(nodes.every((node) => node.fence_closed));
});

test('tracks real fence closure without changing unsupported code fences', () => {
  assert.equal(parser.parse('```mermaid\nflowchart LR\nA --> B', {})[0].meta.fence_closed, false);
  assert.equal(parser.parse('```mermaid\nflowchart LR\n``` more text', {})[0].meta.fence_closed, false);
  const quoted = parser.parse('> ~~~mermaid\n> flowchart LR\n> ~~~~', {});
  assert.equal(quoted.find((token) => token.type === 'fence').meta.fence_closed, true);
  assert.equal(parser.parse('```js\nconst n = 2;\n```', {})[0].meta, null);
  assert.equal(parser.parse('```plantuml\n!include input.puml\n```', {})[0].meta, null);
});

test('preserves the raw weather data for the shared card renderer', () => {
  const inputs = [
    [' yaml', 'location: Beijing\ntemperature: 5.2\nsource: Open-Meteo', 'yaml'],
    [' json', '{"location":"Beijing","temperature":0,"units":"imperial"}', 'json'],
    ['', 'location: Beijing\ntemperature: 5.2', 'yaml'],
  ];
  for (const [header, body, format] of inputs) {
    const [card] = parser.parse(`:::weather${header}\n${body}\n:::`, {});
    assert.equal(card.type, 'guest_weather');
    assert.equal(card.meta.value.trimEnd(), body);
    assert.equal(card.meta.data.format, format);
  }
  const [code] = parser.parse('```text\n:::weather\nlocation: Beijing\n:::\n```', {});
  assert.equal(code.type, 'fence');
  assert.equal(code.meta, null);
});

test('recognizes inline math in Markdown and preserves its TeX source', () => {
  const [inline] = parser.parseInline(String.raw`Inline $x_i^2$ and **$\frac{1}{2}$**.`, {});
  assert.deepEqual(inline.children.filter((token) => token.type === 'math_inline').map((token) => token.content), [
    'x_i^2', String.raw`\frac{1}{2}`,
  ]);
  const [escapedDelimiter] = parser.parseInline(String.raw`Formula $x + \$ + y$.`, {});
  assert.equal(escapedDelimiter.children.find((token) => token.type === 'math_inline')?.content, String.raw`x + \$ + y`);
});

test('keeps prices selectable when a sentence also contains inline math', () => {
  for (const [source, prefix, tex, suffix] of [
    ['Costs $5 per month and $x$ is the rate.', 'Costs $5 per month and ', 'x', ' is the rate.'],
    ['Costs $5 or $10 per month and $x$ is the rate.', 'Costs $5 or $10 per month and ', 'x', ' is the rate.'],
    ['Costs $5 per month and $5x$ is the total.', 'Costs $5 per month and ', '5x', ' is the total.'],
  ]) {
    const { units } = prepareGuestMarkdown(parser.parse(source, {}));
    assert.deepEqual(units.map((unit) => [unit.kind, unit.text ?? unit.node.value]), [
      ['text', prefix], ['atom', tex], ['text', suffix],
    ]);
  }
});

test('recognizes multiline display math and retains the line breaks', () => {
  const tex = ['\\begin{aligned}', 'x &= 1 \\\\', 'y &= 2', '\\end{aligned}'].join('\n');
  const source = `Before\n$$\n${tex}\n$$\nAfter`;
  const display = parser.parse(source, {}).find((token) => token.type === 'math_block');
  assert.equal(display?.content, tex);
  assert.equal(parser.parse('> $$\n> x^2\n> $$', {}).find((token) => token.type === 'math_block')?.content, 'x^2');
});

test('leaves escaped, unfinished and code math as literal text', () => {
  for (const input of [String.raw`Escaped \$x^2\$`, '`$x^2$`', 'Price $5', 'Price $5 or $10', '$ x$', '$x $', '$x\ny$', '$$\nx^2']) {
    const tokens = parser.parse(input, {}).flatMap((token) => [token, ...token.children ?? []]);
    assert.equal(tokens.some(({ type }) => type.startsWith('math_')), false, input);
  }
  assert.equal(parser.parse('```tex\n$$\nx^2\n$$\n```', {})[0].type, 'fence');
});

test('indexes formatted paragraphs as one selectable document', () => {
  const { blocks, units } = prepareGuestMarkdown(parser.parse('# Start **here**\n\nNext \u4e2d\u6587 line.\n\nThird.', {}));
  assert.equal(units.map((unit) => unit.text ?? '').join(''), 'Start here\nNext \u4e2d\u6587 line.\nThird.');
  const first = blocks[0].children[0];
  const second = blocks[1].children[0];
  assert.deepEqual(first.unitIds.map((id) => units.find((unit) => unit.unitId === id).text), ['Start ', 'here']);
  assert.equal(units.find((unit) => unit.unitId === second.unitIds[0]).text, 'Next \u4e2d\u6587 line.');
  assert.equal(new Set(units.map(({ unitId }) => unitId)).size, units.length);
});

test('keeps inline formula offsets and ignores standalone diagram source', () => {
  const markdown = 'Before $x^2$ after.\n\n```mermaid\nflowchart LR\nA --> B\n```\n\n```js\nconst n = 2;\n```';
  const { blocks, units } = prepareGuestMarkdown(parser.parse(markdown, {}));
  const line = blocks[0].children[0];
  const atom = units.find((unit) => unit.unitId === line.children[1].unitId);
  assert.equal(atom.kind, 'atom');
  assert.ok(line.unitIds.includes(atom.unitId));
  assert.equal(units.map((unit) => unit.text ?? '').join(''), 'Before  after.\nconst n = 2;');
  assert.equal(blocks[1].unitIds, undefined);
});

test('keeps paragraph and text positions when a streaming reply appends content', () => {
  const initial = prepareGuestMarkdown(parser.parse('Start\n\nNext', {}));
  const appended = prepareGuestMarkdown(parser.parse('Start\n\nNext line.\n\nThird.', {}));
  const ids = (doc) => doc.blocks.map((block) => block.children[0].unitIds);
  assert.deepEqual(ids(appended).slice(0, 2), ids(initial));
});
