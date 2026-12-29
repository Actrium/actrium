import { expect, mock, test } from 'bun:test';

const nativeRender = mock(async () => '<svg/>');
mock.module('@goaskaway/graphviz-anywhere-rn', () => ({ renderDot: nativeRender }));
mock.module('react-native-svg/src/index', () => ({
  default: 'svg',
  parse: (root, middleware) => middleware(root),
}));

const { renderDot } = await import('./guest-graphviz-native');
const { parse } = await import('./guest-diagram-svg');
const vega = require('./shims/vega-loader');

test('Graphviz rejects file references before calling the native adapter', async () => {
  await expect(renderDot('digraph { a [image="external.png"] }', 'dot', 'svg'))
    .rejects.toThrow('Guest Graphviz diagrams cannot load external files.');
  expect(nativeRender).not.toHaveBeenCalled();
  const source = 'digraph { a -> b }';
  expect(await renderDot(source, 'neato', 'svg')).toBe('<svg/>');
  expect(nativeRender.mock.calls).toEqual([[source, 'neato', 'svg']]);
});

test('SVG removes nested image elements before passing text to the renderer', () => {
  const text = { tag: 'text', children: ['label'] };
  const group = { tag: 'g', children: [{ tag: 'image' }, text, { tag: 'feImage' }] };
  const middleware = mock(root => root);
  const result = parse({ tag: 'svg', children: [group] }, middleware);
  expect(middleware.mock.calls[0][0].children[0].children).toEqual([text]);
  expect(result.children[0].children).toEqual([text]);
});

test('Vega keeps inline data parsing and rejects external loading and URL sanitization', async () => {
  const loader = vega.loader();
  expect(vega.read('[{"x":1}]', { type: 'json' })).toEqual([{ x: 1 }]);
  for (const action of ['load', 'sanitize']) {
    await expect(loader[action]('https://example.invalid/data.json'))
      .rejects.toThrow('Guest charts cannot load external resources.');
  }
});
