import { afterEach, beforeEach, expect, mock, spyOn, test } from 'bun:test';
import React, { act, useEffect, useRef } from 'react';
import { create } from 'react-test-renderer';
import { shouldDeferDiagramRender } from '@goaskaway/supramark-core';
import { createDocumentSelection } from './document-selection';

const paragraph = (value) => ({ type: 'paragraph', children: [{ type: 'text', value }] });
const parse = mock(async (source) => ({ type: 'root', children: [paragraph('Parsed: ' + source)] }));
const range = {
  anchor: { unitId: 'text', offset: 0 },
  focus: { unitId: 'text', offset: 1 },
};

function Renderer({ ast = { children: [] }, selection, theme, containerRenderers, onOpenHtmlPage }) {
  const text = ast.children.find((node) => node.type === 'paragraph')?.children[0]?.value;
  const dark = theme === 'dark';
  const styles = {
    paragraph: { color: dark ? '#ffffff' : '#222329' },
    h2: { color: dark ? '#ffffff' : undefined },
    codeBlock: { backgroundColor: dark ? '#2d2d2d' : '#f5f5f5' },
    table: { borderWidth: 1, borderColor: dark ? '#444' : '#ddd' },
  };
  const currentText = useRef(text);
  currentText.current = text;
  // Supramark provides a stable handle for the lifetime of the renderer.
  useEffect(() => {
    selection.onHandleReady({ getSelectedText: () => currentText.current, clearSelection() {} });
    return () => selection.onHandleReady(null);
  }, []);
  return <>
    {text !== undefined && <paragraph theme={theme} onSelect={() => selection.onSelectionChange(range)}>{text}</paragraph>}
    {ast.children.map((node, key) => node.type === 'container'
      ? containerRenderers?.[node.name]?.({ node, key, styles, onOpenHtmlPage })
      : null)}
  </>;
}

mock.module('react-native', () => ({
  Text: 'text', View: 'view', Pressable: 'pressable',
  DeviceEventEmitter: {}, NativeModules: {},
  Platform: { OS: 'windows' }, PlatformColor: name => name, UIManager: {}, findNodeHandle: () => null,
}));
mock.module('@goaskaway/supramark-d2-native-rn', () => ({}));
mock.module('@goaskaway/supramark-markdown-native-rn', () => ({}));
mock.module('@goaskaway/supramark-mermaid-native-rn', () => ({}));
mock.module('@goaskaway/supramark-plantuml-native-rn', () => ({}));
mock.module('@goaskaway/supramark-core/rn', () => ({ parse }));
mock.module('@goaskaway/supramark-rn', () => ({ Supramark: Renderer }));
mock.module('keel/host/preset', () => ({ InitialScrollContent: ({ children }) => children }));
const { DocumentSelectionContext } = await import('./DocumentSelectionSurface');

const { Supramark } = await import('./guest-markdown-renderer.supramark');
const { Supramark: WindowsSupramark } = await import('../../../../windows/rnw/GuestSupramark');
const { GuestSelectionSurface } = await import('../../../../windows/rnw/GuestSelection');
let renderer;
let actEnvironment;

beforeEach(() => {
  actEnvironment = globalThis.IS_REACT_ACT_ENVIRONMENT;
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
});

afterEach(async () => {
  await act(async () => renderer?.unmount());
  renderer = undefined;
  parse.mockClear();
  globalThis.IS_REACT_ACT_ENVIRONMENT = actEnvironment;
});

test('publishes parsed prefixes during a stream and coalesces pending revisions', async () => {
  let finishFirst;
  let finishLatest;
  parse.mockImplementationOnce(() => new Promise((resolve) => { finishFirst = resolve; }));
  parse.mockImplementationOnce(() => new Promise((resolve) => { finishLatest = resolve; }));
  await render({ markdown: 'First line' });
  await render({ markdown: 'First line\nSecond' });
  await render({ markdown: 'First line\nSecond line' });
  expect(parse.mock.calls.map(([source]) => source)).toEqual(['First line']);

  await act(async () => finishFirst({ type: 'root', children: [paragraph('First line')] }));
  expect(renderer.root.findByType(Renderer).props.markdown).toBe('First line');
  expect(parse.mock.calls.map(([source]) => source)).toEqual(['First line', 'First line\nSecond line']);
  await act(async () => finishLatest({ type: 'root', children: [paragraph('First line\nSecond line')] }));
  expect(renderer.root.findByType(Renderer).props.markdown).toBe('First line\nSecond line');
});

async function render(props, surface) {
  await act(async () => {
    const tree = (
      <DocumentSelectionContext.Provider value={surface}>
        <Supramark {...props} />
      </DocumentSelectionContext.Provider>
    );
    if (renderer) renderer.update(tree);
    else renderer = create(tree);
  });
}

test.each(['light', 'dark'])('renders literal errors as paragraphs in the %s theme', async (theme) => {
  const markdown = '# Failure in **request** with `code`\nDetails';
  await render({ markdown, theme, variant: 'error' });

  expect(renderer.root.findByType(Renderer).props.ast.children).toEqual([paragraph(markdown)]);
  expect(renderer.root.findByType('paragraph').props).toMatchObject({ children: markdown, theme });
  expect(parse).not.toHaveBeenCalled();
});

test('applies the source length limit only to ordinary Markdown', async () => {
  const markdown = 'x'.repeat(64 * 1024 + 1);
  await render({ markdown });
  expect(renderer.toJSON().children).toEqual(['Invalid Markdown source.']);
  await render({ markdown, variant: 'error' });
  expect(renderer.root.findByType('paragraph').props.children).toBe(markdown);
  await render({ markdown: null, variant: 'error' });
  expect(renderer.toJSON().children).toEqual(['Invalid Markdown source.']);
  expect(parse).not.toHaveBeenCalled();
});

test('passes supported diagram nodes through and keeps other diagrams readable as code', async () => {
  const supported = [
    'echarts', 'vega', 'vega-lite', 'chart', 'chartjs', 'dot', 'graphviz',
    'mermaid', 'd2',
  ];
  const unsupported = ['unknown'];
  const diagrams = [...supported, ...unsupported].map((engine) => ({
    type: 'diagram', engine, code: `${engine} source`, meta: {},
  }));
  const intro = paragraph('Diagrams');
  parse.mockResolvedValueOnce({ type: 'root', children: [intro, ...diagrams] });

  await render({ markdown: 'Diagrams' });

  expect(renderer.root.findByType(Renderer).props.ast.children).toEqual([
    intro,
    ...diagrams.slice(0, supported.length),
    ...unsupported.map((engine) => ({ type: 'code', value: `${engine} source` })),
  ]);
});

test('defers an open diagram until its fence closes or the Guest completes that revision', async () => {
  const markdown = '```mermaid\nflowchart LR\nA --> B';
  const diagram = { type: 'diagram', engine: 'mermaid', code: 'flowchart LR\nA --> B', fence_closed: false };
  const root = { type: 'root', children: [diagram] };
  parse.mockResolvedValueOnce(root);
  await render({ markdown });
  const deferred = () => {
    const { ast, sourceState } = renderer.root.findByType(Renderer).props;
    return shouldDeferDiagramRender(ast.children[0], sourceState);
  };
  expect(deferred()).toBe(true);

  await render({ markdown, sourceState: 'complete' });
  expect(deferred()).toBe(false);
  expect(parse).toHaveBeenCalledTimes(1);

  await render({ markdown, sourceState: 'streaming' });
  let finishParse;
  parse.mockImplementationOnce(() => new Promise((resolve) => { finishParse = resolve; }));
  const closed = markdown + '\n```';
  await render({ markdown: closed, sourceState: 'complete' });
  expect(deferred()).toBe(true);
  await act(async () => finishParse({ ...root, children: [{ ...diagram, fence_closed: true }] }));
  await render({ markdown: closed, sourceState: 'streaming' });
  expect(deferred()).toBe(false);
});

test.each([
  '@startuml\n!include /tmp/private.puml\n@enduml',
  '@startuml\n!inc\\\nlude /tmp/private.puml\n@enduml',
  '@startuml\ntitle %getenv("HOME")\n@enduml',
  '@startuml\ntitle %load_json("/tmp/private.json")\n@enduml',
  '@startuml\nAlice -> Bob: <img:/tmp/private.png>\n@enduml',
  '@startuml\nAlice -> Bob: <i\\\nmg:/tmp/private.png>\n@enduml',
  '@startuml\nAlice -> Bob:   \n@enduml',
  '@startuml\nAlice -> Bob: Hello: Bob\n@enduml',
])('keeps unsupported PlantUML as source', async (code) => {
  parse.mockResolvedValueOnce({
    type: 'root', children: [{ type: 'diagram', engine: 'plantuml', code, meta: {} }],
  });

  await render({ markdown: code });

  expect(renderer.root.findByType(Renderer).props.ast.children).toEqual([{ type: 'code', value: code }]);
});

test.each([
  '@startuml\nparticipant Alice\nAlice -> Bob: Hello!\n@enduml',
  '@startuml\nAlice -> Bob \t: \t Cafe\u0301 (ready)!\n@enduml',
  '@startuml\nclass Client\nclass Service\nClient --> Service\n@enduml',
])('renders plain PlantUML declarations and relationships', async (code) => {
  const diagram = { type: 'diagram', engine: 'plantuml', code, meta: {} };
  parse.mockResolvedValueOnce({ type: 'root', children: [diagram] });

  await render({ markdown: diagram.code });

  expect(renderer.root.findByType(Renderer).props.ast.children).toEqual([diagram]);
});

test('enables and passes through inline and block math', async () => {
  const markdown = 'Inline $x^2$\n\n$$\ny^2\n$$';
  const children = [
    { type: 'paragraph', children: [{ type: 'text', value: 'Inline ' }, { type: 'math_inline', value: 'x^2' }] },
    { type: 'math_block', value: 'y^2' },
  ];
  parse.mockResolvedValueOnce({ type: 'root', children });

  await render({ markdown });

  const { ast, config } = renderer.root.findByType(Renderer).props;
  expect(ast.children).toEqual(children);
  expect(config.features).toContainEqual({ id: '@supramark/feature-math', enabled: true });
  expect(parse).toHaveBeenCalledWith(markdown, { config });
});

async function renderWeather(format, value, theme) {
  parse.mockResolvedValueOnce({ type: 'root', children: [{
    type: 'container', name: 'weather', mode: 'opaque', data: { format, location: 'Beijing' }, value, children: [],
  }] });
  await render({ markdown: `:::weather ${format}\n${value}\n:::`, theme });
  return renderer.root.findAllByType('text').map((node) => node.props.children);
}

test('renders supplied weather data from the raw YAML or JSON body', async () => {
  expect(await renderWeather('yaml', 'location: Beijing\ntemperature: 5.2\nsource: Open-Meteo'))
    .toEqual(['Beijing', '5.2 °C', 'Open-Meteo']);
  expect(await renderWeather('json', '{"location":"Beijing","temperature":0,"units":"imperial"}'))
    .toEqual(['Beijing', '0 °F']);
});

test('renders a white borderless weather card with dark text in dark mode', async () => {
  await renderWeather('yaml', 'location: Beijing\ntemperature: 5.2\nsource: Open-Meteo', 'dark');
  const flattenStyle = (style) => Object.assign({}, ...[style].flat(Infinity));
  const cardStyle = flattenStyle(renderer.root.findByType('view').props.style);
  expect(cardStyle.backgroundColor).toBe('#ffffff');
  expect(cardStyle).not.toHaveProperty('borderWidth');
  for (const { props } of renderer.root.findAllByType('text')) {
    expect(flattenStyle(props.style).color).toBe('#222329');
  }
});

test.each(['location: Beijing', 'location: Beijing\ntemperature: .nan', 'location: ['])
  ('shows an unavailable message for unusable weather input %j', async (value) => {
    expect(await renderWeather('yaml', value)).toEqual(['Weather data unavailable.']);
  });

test('parses again when returning from error mode with the same text', async () => {
  const markdown = '**failure**';
  await render({ markdown });
  expect(renderer.root.findByType('paragraph').props.children).toBe('Parsed: ' + markdown);
  expect(parse).toHaveBeenCalledTimes(1);
  await render({ markdown, variant: 'error' });
  expect(renderer.root.findByType('paragraph').props.children).toBe(markdown);
  expect(parse).toHaveBeenCalledTimes(1);

  let finishParse;
  parse.mockImplementationOnce(() => new Promise((resolve) => { finishParse = resolve; }));
  await render({ markdown });
  expect(parse).toHaveBeenCalledTimes(2);
  expect(renderer.toJSON()).toBeNull();
  await act(async () => finishParse({ type: 'root', children: [paragraph('Reparsed: ' + markdown)] }));
  expect(renderer.root.findByType('paragraph').props.children).toBe('Reparsed: ' + markdown);
});

test('keeps the current document visible and selectable until the appended Markdown is parsed', async () => {
  const surface = createDocumentSelection();
  const copy = mock();
  const first = 'First paragraph';
  const markdown = first + '\n\nSecond paragraph';
  await render({ markdown: first }, surface);
  const previous = renderer.root.findByType(Renderer).props;

  let finishParse;
  parse.mockImplementationOnce(() => new Promise((resolve) => { finishParse = resolve; }));
  await render({ markdown }, surface);
  expect(renderer.root.findByType(Renderer).props).toMatchObject({ markdown: first, ast: previous.ast });
  renderer.root.findByType('paragraph').props.onSelect();
  surface.copy(copy);
  expect(copy.mock.calls).toEqual([['Parsed: ' + first]]);

  const children = [...previous.ast.children, paragraph('Second paragraph')];
  await act(async () => finishParse({ type: 'root', children }));
  const updated = renderer.root.findByType(Renderer).props;
  expect(updated).toMatchObject({ markdown, ast: { children } });
  expect(updated.selection).toBe(previous.selection);
  expect(renderer.root.findByType('paragraph').props.children).toBe('Parsed: ' + first);
});

test.each([
  ['a replacement', 'Different message'],
  ['an empty source', ''],
])('clears the previous document and selection while parsing %s', async (_label, markdown) => {
  const onAvailabilityChange = mock();
  const surface = createDocumentSelection(onAvailabilityChange);
  const copy = mock();
  const first = 'First message';
  await render({ markdown: first }, surface);
  renderer.root.findByType('paragraph').props.onSelect();
  surface.copy(copy);
  expect(copy.mock.calls).toEqual([['Parsed: ' + first]]);

  let finishParse;
  parse.mockImplementationOnce(() => new Promise((resolve) => { finishParse = resolve; }));
  await render({ markdown }, surface);
  expect(renderer.root.findAllByType(Renderer)).toHaveLength(0);
  expect(onAvailabilityChange.mock.calls).toEqual([[true], [false]]);
  surface.copy(copy);
  expect(copy).toHaveBeenCalledTimes(1);

  await act(async () => finishParse({ type: 'root', children: [paragraph('Parsed: ' + markdown)] }));
  expect(renderer.root.findByType(Renderer).props.markdown).toBe(markdown);
});

test('renders replacement Markdown without waiting for the superseded parse', async () => {
  await render({ markdown: 'First' });
  let finishOlder;
  let finishLatest;
  parse.mockImplementationOnce(() => new Promise((resolve) => { finishOlder = resolve; }));
  await render({ markdown: 'First second' });
  parse.mockImplementationOnce(() => new Promise((resolve) => { finishLatest = resolve; }));
  await render({ markdown: 'Replacement' });
  expect(renderer.root.findAllByType(Renderer)).toHaveLength(0);
  expect(typeof finishLatest).toBe('function');
  await act(async () => finishLatest({ type: 'root', children: [paragraph('Latest')] }));
  expect(renderer.root.findByType(Renderer).props.markdown).toBe('Replacement');
  await act(async () => finishOlder({ type: 'root', children: [paragraph('Older')] }));
  expect(renderer.root.findByType(Renderer).props.markdown).toBe('Replacement');
  expect(renderer.root.findByType('paragraph').props.children).toBe('Latest');
});

test('a failed Markdown preview parse falls back to the source', async () => {
  const onPreviewError = mock(() => {});
  parse.mockRejectedValueOnce(new Error('Parse failed'));
  await render({ markdown: 'Source', sourceState: 'complete', onPreviewError });
  expect(onPreviewError).toHaveBeenCalledTimes(1);
});

test('reports a failed parse and keeps the last successful result while retrying an append', async () => {
  await render({ markdown: 'First' });
  parse.mockRejectedValueOnce(new Error('Parse failed'));
  await render({ markdown: 'First invalid revision' });
  expect(renderer.root.findByType('text').props.children).toBe('Could not parse Markdown.');

  let finishParse;
  parse.mockImplementationOnce(() => new Promise((resolve) => { finishParse = resolve; }));
  await render({ markdown: 'First recovered revision' });
  expect(renderer.root.findByType(Renderer).props.markdown).toBe('First');
  await act(async () => finishParse({ type: 'root', children: [paragraph('Recovered')] }));
  expect(renderer.root.findByType('paragraph').props.children).toBe('Recovered');
});

test.each(['shared', 'windows'])('%s renderer copies raw code through the Host clipboard', async (platform) => {
  const writeText = mock(() => {});
  const code = 'if (ready) {\n  start();\n}';
  const markdown = '```js\n' + code + '\n```';
  if (platform === 'windows') {
    await act(async () => {
      renderer = create(
        <GuestSelectionSurface writeText={writeText}>
          <WindowsSupramark markdown={markdown} />
        </GuestSelectionSurface>
      );
    });
  } else {
    await render({ markdown }, { ...createDocumentSelection(), writeText });
  }
  const { onCopyCode } = renderer.root.findByType(Renderer).props;
  await onCopyCode(code, { type: 'code', lang: 'js', value: code });
  expect(writeText.mock.calls).toEqual([[code]]);
});

test('keeps code copy disabled without a clipboard and propagates write failures', async () => {
  const props = { markdown: '```js\nstart();\n```' };
  await render(props);
  expect(renderer.root.findByType(Renderer).props.onCopyCode).toBeUndefined();

  const failure = new Error('Clipboard unavailable');
  const writeText = async () => { throw failure; };
  await render(props, { ...createDocumentSelection(), writeText });
  const { onCopyCode } = renderer.root.findByType(Renderer).props;
  await expect(onCopyCode('start();')).rejects.toBe(failure);
});

test('copies toolbar selections through the Host selection surface', async () => {
  const copied = mock();
  const surface = { ...createDocumentSelection(), toolbar: true, writeText: copied };
  await render({ markdown: 'First' }, surface);
  const { selection } = renderer.root.findByType(Renderer).props;
  expect(selection.toolbar).toBe(true);

  selection.onAction({ payload: '# First', text: 'First' });
  selection.onAction({ payload: undefined, text: 'First' });
  expect(copied.mock.calls).toEqual([['# First'], ['First']]);
});

test('reports the new selection to the Host after error text changes', async () => {
  const surface = createDocumentSelection();
  const copy = mock();
  await render({ markdown: 'First error', variant: 'error' }, surface);
  renderer.root.findByType('paragraph').props.onSelect();
  surface.copy(copy);
  expect(copy.mock.calls).toEqual([['First error']]);

  await render({ markdown: 'Updated error', variant: 'error' }, surface);
  surface.copy(copy);
  expect(copy).toHaveBeenCalledTimes(1);
  renderer.root.findByType('paragraph').props.onSelect();
  surface.copy(copy);
  expect(copy.mock.calls).toEqual([['First error'], ['Updated error']]);
  expect(parse).not.toHaveBeenCalled();
});

test('HTML cards opt in without reparsing and send only the tapped page to the current callback', async () => {
  const html = '<html>\n<body>\u4f60\u597d &amp; hello</body>\n</html>';
  const markdown = `:::html Demo\n${html}\n:::`;
  const node = { type: 'container', name: 'html', mode: 'opaque', params: 'Demo', data: { html }, children: [] };
  parse.mockResolvedValueOnce({ type: 'root', children: [node] });
  const props = () => renderer.root.findByType(Renderer).props;
  await render({ markdown });
  expect(props().ast.children).toEqual([]);
  expect(props().onOpenHtmlPage).toBeUndefined();
  expect(props().containerRenderers.html({ node })).toBeNull();

  const first = mock();
  await render({ markdown, onOpenHtmlPage: first });
  expect(props().ast.children).toEqual([node]);
  expect(first).not.toHaveBeenCalled();
  const handler = props().onOpenHtmlPage;
  await render({ markdown, theme: 'dark', onOpenHtmlPage: first });
  expect(props().onOpenHtmlPage).toBe(handler);
  props().onOpenHtmlPage(props().ast.children[0]);
  expect(first.mock.calls).toEqual([[{ title: 'Demo', html }]]);

  const next = mock();
  await render({ markdown, onOpenHtmlPage: next });
  props().onOpenHtmlPage({ ...node, data: { title: 'Page', html } });
  expect(next.mock.calls).toEqual([[{ title: 'Page', html }]]);
  props().onOpenHtmlPage({ ...node, params: undefined });
  expect(next).toHaveBeenLastCalledWith({ title: '', html });
  expect(next).toHaveBeenCalledTimes(2);
  expect(first).toHaveBeenCalledTimes(1);
  await render({ markdown, onOpenHtmlPage: true });
  expect(props().onOpenHtmlPage).toBeUndefined();
  expect(props().ast.children).toEqual([]);
  expect(parse).toHaveBeenCalledTimes(1);
});

test('invalid HTML and failed Guest handlers report errors without leaking page content or blocking later taps', async () => {
  const html = '<p>private</p>';
  const onOpenHtmlPage = mock()
    .mockImplementationOnce(() => { throw new Error(html); })
    .mockImplementationOnce(async () => { throw new Error(html); });
  await render({ markdown: 'Demo', onOpenHtmlPage });
  const open = renderer.root.findByType(Renderer).props.onOpenHtmlPage;
  const report = spyOn(console, 'warn').mockImplementation(() => {});
  try {
    await open({ data: { html: 123 } });
    expect(onOpenHtmlPage).not.toHaveBeenCalled();
    await open({ data: { html } });
    await open({ data: { html } });
    await open({ data: { html } });
    expect(onOpenHtmlPage).toHaveBeenCalledTimes(3);
    expect(report).toHaveBeenCalledTimes(3);
    expect(JSON.stringify(report.mock.calls)).not.toContain(html);
  } finally {
    report.mockRestore();
  }
});

test.each(['light', 'dark'])('HTML card shows a compact %s label and opens only the tapped page', async (theme) => {
  const page = (params, html) => ({ type: 'container', name: 'html', params, data: { html }, children: [] });
  const pages = [page('Report', '<p>private</p>'), page(undefined, '<p>other</p>')];
  parse.mockResolvedValueOnce({ type: 'root', children: pages });
  const onOpenHtmlPage = mock();
  await render({ markdown: 'Two pages', theme, onOpenHtmlPage });
  const [report, untitled] = renderer.root.findAllByType('pressable');
  expect(report.props.accessibilityRole).toBe('button');
  expect(report.props.accessibilityLabel).toBe('Report, HTML');
  expect(untitled.props.accessibilityLabel).toBe('HTML');
  const labels = report.findAllByType('text').map(({ props }) => props.children);
  expect(labels).toEqual(['</>', 'Report', 'HTML', '\u2197']);
  expect(report.props.style({ pressed: false }).backgroundColor).toBe(theme === 'dark' ? '#2d2d2d' : '#f5f5f5');
  expect(onOpenHtmlPage).not.toHaveBeenCalled();
  await untitled.props.onPress();
  expect(onOpenHtmlPage.mock.calls).toEqual([[{ title: '', html: '<p>other</p>' }]]);
});
