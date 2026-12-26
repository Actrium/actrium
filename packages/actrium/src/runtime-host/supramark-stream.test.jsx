import { afterEach, beforeEach, expect, mock, test } from 'bun:test';
import React, { act } from 'react';
import { create } from 'react-test-renderer';
import { createMarkdownParseScheduler } from './markdown-parse-scheduler.mjs';

// Exercise the patched renderer and scheduler with only the platform and parser stubbed.
mock.module('react-native', () => ({
  AccessibilityInfo: { addEventListener: () => ({ remove() {} }), isScreenReaderEnabled: async () => false },
  NativeModules: { SettingsManager: { settings: { AppleLanguages: ['en-US'] } } },
  I18nManager: { isRTL: false }, UIManager: {}, findNodeHandle: () => null,
  Text: 'text', View: 'view', Pressable: 'pressable', Image: 'image', ScrollView: 'scroll',
  ActivityIndicator: 'spinner', TouchableOpacity: 'touchable', Linking: { openURL: mock(async () => {}) }, Dimensions: {},
  StyleSheet: { create: styles => styles, flatten: style => style },
  Platform: { OS: 'macos', select: options => options.default },
}));
mock.module('react-native-svg', () => ({ SvgXml: 'svg', SvgAst: 'svg', parse: mock() }));
mock.module('@goaskaway/supramark-rn-selection', () => ({
  SelectableBlock: 'block', SelectableInlineObject: 'inline', SelectionRoot: 'selection',
  linearizeDocument: () => ({ units: [], blocks: [] }), SelectionToolbarHost: 'toolbar', SelectionUIContext: React.createContext(null),
}));
const renderDiagram = mock(async () => ({ success: false, payload: 'No native engine in tests' }));
mock.module('@goaskaway/supramark-engines/rn', () => ({
  createReactNativeDiagramEngine: () => ({ render: renderDiagram }),
}));
mock.module('@goaskaway/supramark-engines', () => ({ getSvgViewBoxSize: mock() }));
const core = await import('@goaskaway/supramark-core/rn');
const parse = mock();
mock.module('@goaskaway/supramark-core', () => ({ ...core, parse }));
const { Linking } = await import('react-native');
const { Supramark, clearSupramarkRenderCache } = await import('@goaskaway/supramark-rn');

mock.module('./supramark-runtime', () => ({}));
mock.module('keel/host/preset', () => ({ FlatList: 'flat-list', InitialScrollContent: ({ children }) => children }));
mock.module('./DocumentSelectionSurface', () => ({
  DocumentSelectionContext: React.createContext(null), useCopyCode: () => undefined,
}));
const { Supramark: GuestMarkdown } = await import('./guest-markdown-renderer.supramark');

const { Supramark: WindowsMarkdown } = await import('../../../../windows/rnw/GuestSupramark');
const hosts = [['shared', GuestMarkdown], ['windows', WindowsMarkdown]];

let tree;
let previousDev;
let schedule;
let previous;
beforeEach(() => {
  previousDev = globalThis.__DEV__;
  globalThis.__DEV__ = false;
  previous = globalThis.IS_REACT_ACT_ENVIRONMENT;
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  schedule = createMarkdownParseScheduler()();
  parse.mockReset();
  renderDiagram.mockClear();
  Linking.openURL.mockClear();
});

afterEach(async () => {
  await act(async () => tree?.unmount());
  tree = undefined;
  globalThis.__DEV__ = previousDev;
  globalThis.IS_REACT_ACT_ENVIRONMENT = previous;
});

const doc = value => ({ type: 'root', children: [{ type: 'paragraph', children: [{ type: 'text', value }] }] });

test.each(hosts)('%s publishes streaming prefixes, coalesces updates and clears replaced text', async (_, Host) => {
  const first = Promise.withResolvers();
  const last = Promise.withResolvers();
  const replacement = Promise.withResolvers();
  parse.mockReturnValueOnce(first.promise).mockReturnValueOnce(last.promise).mockReturnValueOnce(replacement.promise);
  const update = markdown => act(async () => {
    const view = <Host markdown={markdown} />;
    if (tree) tree.update(view);
    else tree = create(view);
  });
  await update('H');
  await update('He');
  await update('Hello');
  expect(parse.mock.calls.map(([text]) => text)).toEqual(['H']);
  await act(async () => first.resolve(doc('First prefix')));
  expect(parse.mock.calls.map(([text]) => text)).toEqual(['H', 'Hello']);
  expect(JSON.stringify(tree.toJSON())).toContain('First prefix');
  await act(async () => last.resolve(doc('Last revision')));
  expect(JSON.stringify(tree.toJSON())).toContain('Last revision');
  await update('Different');
  expect(JSON.stringify(tree.toJSON())).not.toContain('Last revision');
  await act(async () => replacement.resolve(doc('New message')));
  expect(JSON.stringify(tree.toJSON())).toContain('New message');
});

test('ignores superseded failures and retries the latest failed document', async () => {
  const stale = Promise.withResolvers();
  const current = new Error('Current failure');
  const onError = mock();
  parse.mockReturnValueOnce(stale.promise).mockRejectedValueOnce(current).mockResolvedValueOnce(doc('Recovered'));
  const view = markdown => (
    <Supramark markdown={markdown} sourceState="complete" scheduleDocumentParse={schedule} onError={onError} errorFallback={() => null} />
  );
  await act(async () => { tree = create(view('First')); });
  await act(async () => tree.update(view('Replacement')));
  await act(async () => stale.reject(new Error('Stale failure')));
  expect(onError.mock.calls).toEqual([[current]]);
  await act(async () => tree.update(view('Retry')));
  expect(JSON.stringify(tree.toJSON())).toContain('Recovered');
});

test('the default video renderer loads the poster and opens the source only on press', async () => {
  const src = 'https://example.org/movie.mp4';
  const poster = 'https://example.org/poster.png';
  parse.mockResolvedValueOnce({
    type: 'root',
    children: [{ type: 'container', name: 'video', mode: 'opaque', data: { src, poster }, children: [] }],
  });
  await act(async () => {
    tree = create(<Supramark markdown=":::video" scheduleDocumentParse={schedule} />);
  });
  expect(tree.root.findByType('image').props.source.uri).toBe(poster);
  expect(Linking.openURL).not.toHaveBeenCalled();
  await act(async () => tree.root.findByType('pressable').props.onPress());
  expect(Linking.openURL).toHaveBeenCalledWith(src);
});

test.each([
  ['left', 'flex-start'],
  ['center', 'center'],
  ['right', 'flex-end'],
])('guest diagrams reserve height and align %s while streaming in LTR', async (diagramAlign, alignSelf) => {
  const code = 'flowchart LR\nA --> C';
  parse.mockResolvedValueOnce({
    type: 'root', children: [{ type: 'diagram', engine: 'mermaid', code, fence_closed: false }],
  });
  await act(async () => {
    tree = create(<GuestMarkdown markdown={'```mermaid\n' + code} diagramHeight={240} diagramAlign={diagramAlign} />);
  });
  const { style } = tree.root.findByProps({ testID: 'supramark-diagram-receiving' }).props;
  expect(Object.assign({}, ...[style].flat()))
    .toMatchObject({ height: 240, alignSelf });
});

test.each(hosts)('%s waits for a closed PlantUML fence and isolates a denial while streaming', async (_, Host) => {
  const code = '@startuml\n!include private.puml\n@enduml';
  const prefix = '```plantuml\n' + code;
  const diagram = { type: 'diagram', engine: 'plantuml', code };
  parse.mockResolvedValueOnce({ type: 'root', children: [{ ...diagram, fence_closed: false }] });
  await act(async () => { tree = create(<Host markdown={prefix} sourceState="streaming" />); });
  expect(renderDiagram).not.toHaveBeenCalled();
  expect(tree.root.findByProps({ testID: 'supramark-diagram-receiving' })).toBeDefined();

  parse.mockResolvedValueOnce({
    type: 'root', children: [{ ...diagram, fence_closed: true }, ...doc('Reply continues').children],
  });
  renderDiagram.mockResolvedValueOnce({
    success: false,
    error: { code: 'render_error', message: 'PlantUML resource access denied', details: 'native FFI' },
  });
  await act(async () => {
    tree.update(<Host markdown={prefix + '\n```\nReply continues'} sourceState="streaming" />);
  });
  expect(renderDiagram).toHaveBeenCalledTimes(1);
  const output = JSON.stringify(tree.toJSON());
  expect(output).toContain('For your privacy');
  expect(output).toContain('Reply continues');
  expect(output).not.toMatch(/private\.puml|native FFI|PlantUML resource access denied/);
});

test('Guest Markdown replaces native PlantUML diagnostics without exposing source or blaming permissions', async () => {
  const code = '@startuml\n!include private.puml\n@enduml';
  parse.mockResolvedValueOnce({
    type: 'root', children: [{ type: 'diagram', engine: 'plantuml', code, fence_closed: true }],
  });
  renderDiagram.mockResolvedValueOnce({
    success: false, error: { message: 'supramark_plantuml_render returned 2', details: 'native FFI' },
  });
  await act(async () => {
    tree = create(<GuestMarkdown markdown={'```plantuml\n' + code + '\n```'} sourceState="complete" diagramHeight={300} diagramAlign="right" />);
  });
  const box = tree.root.findByProps({ testID: 'supramark-diagram-error' });
  expect(Object.assign({}, ...[box.props.style].flat())).toMatchObject({ height: 300, alignSelf: 'flex-end' });
  expect(box.findByType('scroll')).toBeDefined();
  const output = JSON.stringify(tree.toJSON());
  expect(output).toContain('Rendering failed');
  expect(output).not.toMatch(/private\.puml|native FFI|supramark_plantuml_render|privacy|Copy source/);
});

test.each(hosts)('%s isolates a failed Mermaid diagram from adjacent text and SVG', async (_, Host) => {
  const code = 'flowchart LR\nA -->';
  parse.mockResolvedValueOnce({
    type: 'root',
    children: [
      ...doc('Before').children,
      { type: 'diagram', engine: 'mermaid', code, fence_closed: true },
      { type: 'diagram', engine: 'd2', code: 'a -> b', fence_closed: true },
      ...doc('After').children,
    ],
  });
  const svg = await import('react-native-svg');
  svg.parse.mockReturnValueOnce({ tag: 'svg', children: [] });
  renderDiagram.mockResolvedValueOnce({ success: false, payload: 'No native engine in tests' })
    .mockResolvedValueOnce({ success: true, format: 'svg', payload: '<svg viewBox="0 0 10 10"><rect/></svg>' });
  await act(async () => {
    tree = create(<Host markdown={'```mermaid\n' + code + '\n```'} sourceState="complete" />);
  });
  const output = JSON.stringify(tree.toJSON());
  expect(output).toContain('Before');
  expect(output).toContain('After');
  expect(output).toContain('View source');
  expect(output).toContain('supramark-diagram-svg');
  expect(output).not.toContain('No native engine in tests');
});

test('a fast macOS pass keeps text and diagram geometry, then mounts the settled SVG once', async () => {
  const { GuestFlatList } = await import('./GuestFlatList');
  const svg = await import('react-native-svg');
  const original = globalThis.requestAnimationFrame;
  let frame;
  globalThis.requestAnimationFrame = callback => { frame = callback; return 1; };
  const flush = () => { const run = frame; frame = undefined; run?.(); };
  const createNodeMock = node => node.type === 'flat-list' ? { getInnerViewRef: () => ({}) } : {
    measureLayout: (_, done) => done(0, node.props.testID === 'supramark-diagram-svg' ? 2000 : 0, 400, 150),
  };
  parse.mockResolvedValueOnce({
    type: 'root', children: [
      ...doc('Continuous text').children,
      { type: 'diagram', engine: 'mermaid', code: 'flowchart TD; C-->D', fence_closed: true },
    ],
  });
  svg.parse.mockReturnValueOnce({ tag: 'svg', children: [] });
  renderDiagram.mockResolvedValueOnce({ success: true, format: 'svg', payload: '<svg viewBox="0 0 10 10"><rect/></svg>' });
  try {
    await act(async () => {
      tree = create(<GuestFlatList rowIds={['a']}>
        <GuestMarkdown markdown="test-fling" sourceState="complete" />
      </GuestFlatList>, { createNodeMock });
    });
    const list = tree.root.findByType('flat-list').props;
    const scroll = y => list.onScroll({ nativeEvent: { contentOffset: { y }, layoutMeasurement: { height: 500 } } });
    await act(async () => { list.onLayout({ nativeEvent: { layout: { height: 500 } } }); flush(); scroll(10); });
    expect(tree.root.findAllByType('svg')).toHaveLength(0);
    await act(async () => { scroll(1100); scroll(1700); flush(); });
    expect(JSON.stringify(tree.toJSON())).toContain('Continuous text');
    expect(tree.root.findAllByProps({ testID: 'supramark-diagram-svg' })).toHaveLength(1);
    expect(tree.root.findAllByType('svg')).toHaveLength(0);
    await act(async () => { await Bun.sleep(150); flush(); });
    expect(tree.root.findAllByType('svg')).toHaveLength(1);
    await act(async () => { scroll(0); scroll(1700); });
    expect(tree.root.findAllByType('svg')).toHaveLength(1);
    expect(renderDiagram).toHaveBeenCalledTimes(1);
  } finally {
    globalThis.requestAnimationFrame = original;
  }
});

test('an open diagram waits for its own completed revision before rendering', async () => {
  const code = 'flowchart LR\nA --> B';
  const diagram = { type: 'diagram', engine: 'mermaid', code, fence_closed: false };
  const document = { type: 'root', children: [diagram] };
  const final = Promise.withResolvers();
  parse.mockResolvedValueOnce(document).mockReturnValueOnce(final.promise);
  const view = state => (
    <Supramark markdown={'```mermaid\n' + code} sourceState={state} scheduleDocumentParse={schedule} />
  );
  await act(async () => { tree = create(view('streaming')); });
  expect(renderDiagram).not.toHaveBeenCalled();
  await act(async () => tree.update(view('complete')));
  expect(renderDiagram).not.toHaveBeenCalled();
  await act(async () => final.resolve(document));
  expect(renderDiagram).toHaveBeenCalledTimes(1);
  expect(renderDiagram.mock.calls[0][0]).toMatchObject({ engine: 'mermaid', code });
});

test('slow parses do not block replacement, other messages or work after unmount', async () => {
  const slow = Promise.withResolvers();
  const other = Promise.withResolvers();
  parse.mockImplementation(async text => {
    if (text === 'A') return slow.promise;
    if (text === 'Other') return other.promise;
    return doc('Parsed ' + text);
  });
  const view = (first, second) => <>
    {first && <GuestMarkdown key="first" markdown={first} />}
    {second && <GuestMarkdown key="second" markdown={second} />}
  </>;
  await act(async () => { tree = create(view('A')); });
  await act(async () => tree.update(view('Append')));
  await act(async () => tree.update(view('Replacement', 'Other')));
  expect(parse.mock.calls.map(([text]) => text)).toEqual(['A', 'Replacement', 'Other']);
  expect(JSON.stringify(tree.toJSON())).toContain('Parsed Replacement');
  await act(async () => tree.update(view('Replacement', 'Other queued')));
  await act(async () => tree.update(view('Replacement', null)));
  await act(async () => tree.update(view('Replacement extended', 'Fresh')));
  expect(JSON.stringify(tree.toJSON())).toContain('Parsed Fresh');
  await act(async () => {
    slow.resolve(doc('Stale'));
    other.resolve(doc('Unmounted'));
  });
  expect(parse.mock.calls.map(([text]) => text)).toEqual(['A', 'Replacement', 'Other', 'Replacement extended', 'Fresh']);
  expect(JSON.stringify(tree.toJSON())).toContain('Parsed Replacement extended');
  expect(JSON.stringify(tree.toJSON())).not.toContain('Stale');
});

test.each(['First recovered', 'Replacement'])('scopes errors and pending snapshots to %s', async markdown => {
  const pending = Promise.withResolvers();
  const onPreviewError = mock();
  const failure = new Error('OLD FAILURE');
  parse.mockResolvedValueOnce(doc('Formatted prefix')).mockRejectedValueOnce(failure).mockReturnValueOnce(pending.promise);
  const view = text => <GuestMarkdown markdown={text} onPreviewError={onPreviewError} />;
  await act(async () => { tree = create(view('First')); });
  await act(async () => tree.update(view('First broken')));
  expect(JSON.stringify(tree.toJSON())).toContain('OLD FAILURE');
  await act(async () => tree.update(view(markdown)));
  const waiting = JSON.stringify(tree.toJSON());
  expect(waiting).not.toContain('OLD FAILURE');
  expect(waiting.includes('Formatted prefix')).toBe(markdown.startsWith('First'));
  await act(async () => pending.resolve(doc('Finished')));
  expect(JSON.stringify(tree.toJSON())).toContain('Finished');
  expect(onPreviewError.mock.calls).toEqual([[failure]]);
});

test.each(hosts)('%s discards a replaced stream even when its prefix matches again', async (platform, Host) => {
  const first = Promise.withResolvers();
  const last = Promise.withResolvers();
  parse.mockImplementation(async text => {
    if (text === 'A') return first.promise;
    if (text === 'B') return doc('Middle');
    return last.promise;
  });
  await act(async () => { tree = create(<Host markdown="A" />); });
  await act(async () => tree.update(<Host markdown="B" />));
  await act(async () => tree.update(<Host markdown="A again" />));
  await act(async () => first.resolve(doc('Obsolete prefix')));
  const waiting = JSON.stringify(tree.toJSON());
  await act(async () => last.resolve(doc('Latest')));
  expect(parse.mock.calls.map(([text]) => text)).toEqual(
    platform === 'windows' ? ['A', 'A again'] : ['A', 'B', 'A again']
  );
  expect(waiting).not.toContain('Obsolete prefix');
  expect(waiting).not.toContain('Middle');
  expect(JSON.stringify(tree.toJSON())).toContain('Latest');
});

test('the Windows queue still serializes native parses across mounted messages', async () => {
  const slow = Promise.withResolvers();
  parse.mockReturnValueOnce(slow.promise).mockResolvedValueOnce(doc('Second parsed'));
  await act(async () => {
    tree = create(<>
      <WindowsMarkdown markdown="First" />
      <WindowsMarkdown markdown="Second" />
    </>);
  });
  expect(parse.mock.calls.map(([text]) => text)).toEqual(['First']);
  await act(async () => slow.resolve(doc('First parsed')));
  expect(parse.mock.calls.map(([text]) => text)).toEqual(['First', 'Second']);
  expect(JSON.stringify(tree.toJSON())).toContain('Second parsed');
});

test.each(hosts)('%s reports a failed message only once when streaming completes', async (_, Host) => {
  const failure = new Error('Failed to parse');
  const onPreviewError = mock();
  parse.mockRejectedValue(failure);
  const view = (markdown, sourceState) => (
    <Host markdown={markdown} sourceState={sourceState} onPreviewError={onPreviewError} />
  );
  await act(async () => { tree = create(view('First', 'streaming')); });
  await act(async () => tree.update(view('First', 'complete')));
  expect(onPreviewError.mock.calls).toEqual([[failure]]);
  expect(JSON.stringify(tree.toJSON())).toContain('Failed to parse');
  await act(async () => tree.update(view('Second', 'complete')));
  expect(onPreviewError).toHaveBeenCalledTimes(2);
  parse.mockResolvedValueOnce(doc('Recovered'));
  await act(async () => tree.update(view('Second', 'streaming')));
  await act(async () => tree.update(view('Second', 'complete')));
  expect(onPreviewError).toHaveBeenCalledTimes(3);
});

test.each([283, 284])('counts UTF-8 source and node bytes against a %i-byte cache', async maxBytes => {
  clearSupramarkRenderCache();
  // Each document has two 64-byte nodes and two copies of seven UTF-8 bytes.
  const config = { options: { cache: true }, diagram: { defaultCache: { maxBytes } } };
  parse.mockImplementation(async text => doc(text));
  for (const markdown of ['\u4e2d\u{1f600}', '\u6587\u{1f600}', '\u4e2d\u{1f600}']) {
    const view = <Supramark markdown={markdown} sourceState="complete" config={config} />;
    await act(async () => {
      if (tree) tree.update(view);
      else tree = create(view);
    });
  }
  expect(parse).toHaveBeenCalledTimes(maxBytes < 284 ? 3 : 2);
});

test.each(hosts)('%s passes image URLs and custom links to native components', async (_, Host) => {
  const url = 'https://example.org/photo.png';
  const href = 'example-app:open';
  parse.mockResolvedValueOnce({ type: 'root', children: [{ type: 'paragraph', children: [
    { type: 'link', url: href, children: [{ type: 'text', value: 'Open' }] },
    { type: 'image', url, alt: 'Photo' },
  ] }] });
  await act(async () => { tree = create(<Host markdown={`[Open](${href}) ![Photo](${url})`} />); });
  expect(tree.root.findByType('image').props.source.uri).toBe(url);
  expect(Linking.openURL).not.toHaveBeenCalled();
  const link = tree.root.findAllByType('text').find(node => node.props.onPress);
  await act(async () => link.props.onPress({}));
  expect(Linking.openURL.mock.calls).toEqual([[href]]);
});

test.each(hosts)('%s reuses completed history across remounts but never caches a live prefix', async (_, Host) => {
  clearSupramarkRenderCache();
  parse.mockImplementation(async text => doc(text));
  const markdown = '# History\n\n|x|y|\n|-|-|\n|1|2|\n\n```ts\nconst x = 1\n```';
  const mount = async state => {
    await act(async () => {
      tree = create(<Host markdown={markdown} sourceState={state} />);
    });
    await act(async () => tree.unmount());
  };
  await mount('streaming');
  await mount('complete');
  await mount('complete');
  expect(parse).toHaveBeenCalledTimes(2);
  await mount('streaming');
  expect(parse).toHaveBeenCalledTimes(3);
});
