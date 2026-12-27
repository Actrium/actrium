import { expect, mock, test } from 'bun:test';

const nativeRender = mock(async () => '<svg/>');
mock.module('@goaskaway/graphviz-anywhere-rn', () => ({ renderDot: nativeRender }));
mock.module('react-native-svg/src/index', () => ({
  default: 'svg',
  SvgAst: 'svgAST',
  parse: (root, middleware) => middleware(typeof root === 'string' ? { tag: 'svg', children: [] } : root),
}));

const { renderDot } = await import('./guest-graphviz-native');
const { parse, SvgAst } = await import('./guest-diagram-svg');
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

test('native drawing accepts only self-contained static SVG with no stripped images', async () => {
  const { diagramSource } = await import('./static-diagram');
  const clean = { tag: 'svg', children: [{ tag: 'path', children: [] }] };
  const xml = '<svg viewBox="0 0 12 12"><path d="M1 1h3"/></svg>';
  const ast = parse(xml, root => root);
  expect(diagramSource(ast)).toBe(xml);
  expect(diagramSource(clean)).toBeUndefined();
  for (const child of ['image', 'feImage', 'foreignObject', 'animate', 'pattern']) {
    const unsupported = parse('<svg><' + child + '/></svg>', root => root);
    expect(diagramSource(unsupported)).toBeUndefined();
  }
});

test('unused filter definitions allow static rendering, applied filters keep the original renderer', async () => {
  const { diagramSource } = await import('./static-diagram');
  const body = '<defs><filter id="s"><feDropShadow dx="4"/></filter></defs>';
  const safe = '<svg>' + body + '<rect/></svg>';
  expect(diagramSource(parse(safe, root => root))).toBe(safe);
  expect(diagramSource(parse(safe))).toBeUndefined();
  for (const part of ['filter="url(#s)"', 'style="filter: url(#s)"', 'onClick="f()"']) {
    expect(diagramSource(parse('<svg><rect ' + part + '/></svg>', root => root))).toBeUndefined();
  }
});

test('only an unmodified diagram box can use the bitmap backend', () => {
  const ast = parse('<svg><rect/></svg>', node => node);
  const override = { width: '100%', height: '100%', preserveAspectRatio: 'xMidYMid meet' };
  expect(SvgAst({ ast, override: { ...override, fill: 'red' } }).type).toBe('svgAST');
  expect(SvgAst({ ast, override: { ...override, width: 32 } }).type).toBe('svgAST');
  expect(SvgAst({ ast, override, onPress() {} }).type).toBe('svgAST');
});
