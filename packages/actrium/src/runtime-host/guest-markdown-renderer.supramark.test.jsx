import { afterEach, beforeEach, describe, expect, mock, spyOn, test } from 'bun:test';
import React, { act, useEffect, useRef } from 'react';
import { create } from 'react-test-renderer';
import { createDocumentSelection } from './document-selection';

let containers = [];
const nativeRender = mock(async () => '<svg/>');
const renderRestricted = mock(async () => '<svg/>');
let plantuml;
const range = {
  anchor: { unitId: 'text', offset: 0 },
  focus: { unitId: 'text', offset: 1 },
};

function Renderer({ markdown: text, selection, theme, containerRenderers, onOpenHtmlPage }) {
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
    {containers.map((node, key) => node.type === 'container'
      ? containerRenderers?.[node.name]?.({ node, key, styles, onOpenHtmlPage })
      : null)}
  </>;
}

mock.module('react-native', () => ({
  Text: 'text', View: 'view', ScrollView: 'scroll', Pressable: 'pressable',
  DeviceEventEmitter: { addListener: () => ({ remove() {} }) }, NativeModules: {},
  I18nManager: { getConstants: () => ({ localeIdentifier: 'en_US' }) },
  Platform: { OS: 'windows' }, PlatformColor: name => name, UIManager: {}, findNodeHandle: () => null,
}));
mock.module('@goaskaway/supramark-d2-native-rn', () => ({}));
mock.module('@goaskaway/supramark-markdown-native-rn', () => ({}));
mock.module('@goaskaway/supramark-mermaid-native-rn', () => ({}));
mock.module('@goaskaway/supramark-plantuml-native-rn', () => ({ renderRestricted }));
mock.module('@goaskaway/supramark-engines/rn', () => ({
  getNativeEngineAdapter: () => ({ engine: 'plantuml', render: nativeRender }),
  registerNativeEngineAdapter: adapter => { plantuml = adapter; },
}));
mock.module('@goaskaway/supramark-rn', () => ({
  Supramark: Renderer,
  createSupramarkViewport: () => {
    const listeners = new Set();
    return {
      update: range => listeners.forEach(listener => listener(range)),
      subscribe(listener) { listeners.add(listener); return () => listeners.delete(listener); },
    };
  },
}));
mock.module('keel/host/preset', () => ({ FlatList: 'flat-list', InitialScrollContent: ({ children }) => children }));
const { Platform } = await import('react-native');
const { GuestFlatList } = await import('./GuestFlatList');
const { RecoverableScrollView, ScrollRecoveryProvider } = await import('./scroll-recovery');
const { DocumentSelectionSurface, DocumentSelectionContext } = await import('./DocumentSelectionSurface');

const { GuestMarkdown, Supramark } = await import('./guest-markdown-renderer.supramark');
const { Supramark: WindowsSupramark } = await import('../../../../windows/rnw/GuestSupramark');
const { GuestSelectionSurface } = await import('../../../../windows/rnw/GuestSelection');
const hosts = [['shared', Supramark], ['windows', WindowsSupramark]];
let renderer;
let actEnvironment;

beforeEach(() => {
  actEnvironment = globalThis.IS_REACT_ACT_ENVIRONMENT;
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
});

afterEach(async () => {
  await act(async () => renderer?.unmount());
  renderer = undefined;
  Platform.OS = 'windows';
  containers = [];
  nativeRender.mockClear();
  renderRestricted.mockClear();
  globalThis.IS_REACT_ACT_ENVIRONMENT = actEnvironment;
});

async function render(props, surface, Component = Supramark) {
  await act(async () => {
    const tree = (
      <DocumentSelectionContext.Provider value={surface}>
        <Component {...props} />
      </DocumentSelectionContext.Provider>
    );
    if (renderer) renderer.update(tree);
    else renderer = create(tree);
  });
}

test.each(['macos', 'ios', 'android', 'windows'])('%s uses the shared fallback for every engine', async os => {
  const { Platform } = await import('react-native');
  const original = Platform.OS;
  try {
    Platform.OS = os;
    await render({ markdown: 'test', theme: 'dark' }, undefined,
      os === 'windows' ? WindowsSupramark : GuestMarkdown);
    const fallback = renderer.root.findByType(Renderer).props.diagramErrorFallback;
    const error = { code: 'render_error', message: 'error', details: 'native FFI' };
    for (const engine of ['plantuml', 'mermaid', 'd2', 'graphviz', 'dot', 'echarts', 'vega-lite']) {
      expect(fallback({ engine, source: 'source', error }).props).toMatchObject({
        code: 'source', error, dark: true,
      });
    }
  } finally {
    Platform.OS = original;
  }
});

test.each([
  ['left', false, 'flex-start'], ['right', false, 'flex-end'], ['center', false, 'center'],
  ['left', true, 'flex-end'], ['right', true, 'flex-start'],
])('preserves %s error alignment in RTL=%s and scrolls only fixed heights', async (diagramAlign, rtl, alignSelf) => {
  const { I18nManager } = await import('react-native');
  const previous = I18nManager.isRTL;
  try {
    I18nManager.isRTL = rtl;
    for (const diagramHeight of [undefined, 180]) {
      await render({ markdown: 'test', diagramHeight, diagramAlign });
      const { diagramErrorFallback } = renderer.root.findByType(Renderer).props;
      const box = diagramErrorFallback({ engine: 'plantuml', source: 'A -> B', error: { message: 'error' } });
      expect(box.props.style).toMatchObject({ height: diagramHeight, alignSelf });
      expect(box.props.children.type === 'scroll').toBe(diagramHeight !== undefined);
    }
  } finally {
    I18nManager.isRTL = previous;
  }
});

test('GuestMarkdown schedules parsing without a host override', async () => {
  await render({ markdown: 'Hello' }, undefined, GuestMarkdown);
  const { scheduleDocumentParse } = renderer.root.findByType(Renderer).props;
  const signal = new AbortController().signal;
  expect(await scheduleDocumentParse(async () => 'parsed', signal, 'Hello')).toBe('parsed');
});

test.each(hosts)('%s delegates unmodified streams and completion to Supramark', async (_, Component) => {
  const markdown = '  [link](https://example.org) ![image](a.png)\n:::video\n:::\n:::vison\n:::\n$x$\n';
  const onPreviewError = mock();
  const update = async (source, sourceState) => {
    const view = <Component markdown={source} sourceState={sourceState} onPreviewError={onPreviewError} />;
    await act(async () => {
      if (renderer) renderer.update(view);
      else renderer = create(view);
    });
    return renderer.root.findByType(Renderer).props;
  };
  const first = await update(markdown, 'streaming');
  expect(first.markdown).toBe(markdown);
  expect(first.sourceState).toBe('streaming');
  expect(first).not.toHaveProperty('ast');
  expect(first.config.features).toContainEqual({ id: '@supramark/feature-math', enabled: true });
  expect(typeof first.scheduleDocumentParse).toBe('function');
  const last = await update(markdown + 'end', 'complete');
  expect(last.markdown).toBe(markdown + 'end');
  expect(last.sourceState).toBe('complete');
  expect(last.scheduleDocumentParse).toBe(first.scheduleDocumentParse);
  expect(last.diagramErrorFallback).toBe(first.diagramErrorFallback);
  last.onError(new Error('Parse failed'));
  expect(onPreviewError).toHaveBeenCalledTimes(1);
});

test.each(hosts)('%s preserves diagram layout across streaming updates and resets omitted options', async (_, Component) => {
  const update = async props => {
    await render(props, undefined, Component);
    return renderer.root.findByType(Renderer).props.config;
  };
  const defaults = await update({ markdown: 'A' });
  const layout = { diagramHeight: 300, diagramAlign: 'center' };
  const configured = await update({ markdown: 'AB', ...layout });
  expect(configured.diagram).toEqual({ ...defaults.diagram, height: 300, align: 'center' });
  expect(configured.diagram.defaultCache).toEqual({ maxSize: 256 });
  expect(await update({ markdown: 'ABC', ...layout })).toBe(configured);
  const aligned = await update({ markdown: 'ABC', diagramAlign: 'right' });
  expect(aligned.diagram.height).toBeUndefined();
  expect(aligned.diagram.align).toBe('right');
  const fixed = await update({ markdown: 'ABC', diagramHeight: 200 });
  expect(fixed.diagram.height).toBe(200);
  expect(fixed.diagram.align).toBeUndefined();
  expect(await update({ markdown: 'ABC' })).toBe(defaults);
});

test('Windows preserves padding and leaves text line heights to Supramark', async () => {
  await act(async () => {
    renderer = create(<WindowsSupramark markdown="Inline $x$" paddingHorizontal={12} />);
  });
  const { styles } = renderer.root.findByType(Renderer).props;
  expect(styles.root.paddingHorizontal).toBe(12);
  for (const key of ['paragraph', 'listItemText', 'tableCellText']) {
    expect(styles[key]?.lineHeight).toBeUndefined();
  }
});

test.each(['light', 'dark'])('keeps errors selectable and literal in the %s theme', async theme => {
  const markdown = '# Failure in **request** with `code`';
  await render({ markdown, theme, variant: 'error' });
  expect(renderer.root.findByType('text').props).toMatchObject({ selectable: true, children: markdown });
  expect(renderer.root.findAllByType(Renderer)).toHaveLength(0);
});

test.each(hosts)('%s rejects invalid options before rendering Markdown', async (_, Component) => {
  for (const [options, message] of [
    [{ sourceState: 'pending' }, 'Invalid Markdown source state.'],
    [{ paddingHorizontal: -1 }, 'Invalid Markdown padding.'],
    [{ diagramHeight: 0 }, 'Invalid diagram height.'],
    [{ diagramHeight: -1 }, 'Invalid diagram height.'],
    [{ diagramHeight: Infinity }, 'Invalid diagram height.'],
    [{ diagramHeight: '300' }, 'Invalid diagram height.'],
    [{ diagramAlign: 'start' }, 'Invalid diagram alignment.'],
    [{ variant: 'unknown' }, 'Invalid Markdown variant.'],
  ]) {
    await render({ markdown: 'Hello', ...options }, undefined, Component);
    expect(renderer.toJSON().children).toEqual([message]);
    expect(renderer.root.findAllByType(Renderer)).toHaveLength(0);
  }
});

test.each(hosts)('%s applies the source length limit only to ordinary Markdown', async (_, Component) => {
  const markdown = 'x'.repeat(64 * 1024 + 1);
  await render({ markdown }, undefined, Component);
  expect(renderer.toJSON().children).toEqual(['Invalid Markdown source.']);
  await render({ markdown, variant: 'error' }, undefined, Component);
  expect(renderer.root.findByType('text').props.children).toBe(markdown);
  await render({ markdown: null, variant: 'error' }, undefined, Component);
  expect(renderer.toJSON().children).toEqual(['Invalid Markdown source.']);
});

test.each([
  '@startuml\n!include /tmp/private.puml\n@enduml',
  '@startuml\n!inc\\\nlude /tmp/private.puml\n@enduml',
  '@startuml\ntitle %getenv("HOME")\n@enduml',
  '@startuml\ntitle %load_json("/tmp/private.json")\n@enduml',
  '@startuml\nAlice -> Bob: <img:/tmp/private.png>\n@enduml',
  '@startuml\nAlice -> Bob: <i\\\nmg:/tmp/private.png>\n@enduml',
  '@startuml\nBob --> Alice: \uff08return\uff09 %getenv("HOME")\n@enduml',
])('propagates restricted PlantUML denials without retrying the trusted adapter', async code => {
  const denied = Object.assign(new Error('PlantUML resource access denied'), { code: 'RESOURCE_DENIED' });
  renderRestricted.mockRejectedValueOnce(denied);
  await expect(plantuml.render(code)).rejects.toBe(denied);
  expect(renderRestricted).toHaveBeenCalledTimes(1);
  expect(renderRestricted).toHaveBeenCalledWith(code);
  expect(nativeRender).not.toHaveBeenCalled();
});

test.each([
  '@startuml\ntitle Welcome\nAlice -> Bob: Hello: Bob\n@enduml',
  '@startuml\nparticipant "Alice\uff08A\uff09"\n@enduml',
  '@startuml\nparticipant Alice\nAlice -> Bob: Hello!\n@enduml',
  '@startuml\nAlice -> Bob \t: \t Cafe\u0301 (ready)!\n@enduml',
  '@startuml\nclass Client\nclass Service\nClient --> Service\n@enduml',
  // language-allow: Original sequence diagram with full-width parentheses in the return label.
  '@startuml\nBob -> Alice : 同步消息\nBob --> Alice : 虚线（返回）\nBob ->> Alice : 细箭头\n@enduml',
  // language-allow: Exercise every supported Chinese punctuation mark in a message label.
  '@startuml\nAlice -> Bob: 【通知】“你好，世界！”‘确认’：《指南》；甲、乙（选一）…—继续？完成。\n@enduml',
])('forwards self-contained PlantUML unchanged to restricted rendering', async code => {
  expect(plantuml.engine).toBe('plantuml');
  expect(await plantuml.render(code, {})).toBe('<svg/>');
  expect(renderRestricted).toHaveBeenCalledWith(code);
  expect(nativeRender).not.toHaveBeenCalled();
});

async function renderWeather(format, value, theme) {
  containers = [{
    type: 'container', name: 'weather', mode: 'opaque', data: { format, location: 'Beijing' }, value, children: [],
  }];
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

test.each(hosts)('%s releases the selection when switching to literal errors', async (_, Component) => {
  const surface = createDocumentSelection();
  const copy = mock();
  await render({ markdown: 'First' }, surface, Component);
  renderer.root.findByType('paragraph').props.onSelect();
  surface.copy(copy);
  await render({ markdown: 'Error', variant: 'error' }, surface, Component);
  surface.copy(copy);
  expect(copy.mock.calls).toEqual([['First']]);
});

test('HTML cards opt in without reparsing and send only the tapped page to the current callback', async () => {
  const html = '<html>\n<body>\u4f60\u597d &amp; hello</body>\n</html>';
  const markdown = `:::html Demo\n${html}\n:::`;
  const node = { type: 'container', name: 'html', mode: 'opaque', params: 'Demo', data: { html }, children: [] };
  containers = [node];
  const props = () => renderer.root.findByType(Renderer).props;
  await render({ markdown });
  expect(props().onOpenHtmlPage).toBeUndefined();
  expect(props().containerRenderers.html({ node })).toBeNull();

  const first = mock();
  await render({ markdown, onOpenHtmlPage: first });
  expect(first).not.toHaveBeenCalled();
  const handler = props().onOpenHtmlPage;
  await render({ markdown, theme: 'dark', onOpenHtmlPage: first });
  expect(props().onOpenHtmlPage).toBe(handler);
  props().onOpenHtmlPage(node);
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
  containers = pages;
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

test('unrelated history updates leave an unchanged document mounted without rendering it again', async () => {
  const history = { markdown: 'Saved answer', sourceState: 'complete', theme: 'light' };
  await render(history);
  const first = renderer.root.findByType(Renderer).props;
  await render({ ...history });
  expect(renderer.root.findByType(Renderer).props).toBe(first);
  await render({ ...history, theme: 'dark' });
  expect(renderer.root.findByType(Renderer).props.theme).toBe('dark');
});

async function renderSelectionHost(os) {
  Platform.OS = os;
  await act(async () => {
    renderer = create(
      <DocumentSelectionSurface tabId="tab" writeText={mock()} toolbar={os === 'android'}>
        <ScrollRecoveryProvider tabId="tab" scrollViewComponent="scroll">
          <RecoverableScrollView testID="outer">
            <RecoverableScrollView testID="inner">
              <GuestFlatList><Supramark markdown="hello world" /></GuestFlatList>
            </RecoverableScrollView>
            <Supramark markdown="outer document" />
          </RecoverableScrollView>
          <RecoverableScrollView testID="sibling" />
          <RecoverableScrollView testID="disabled" scrollEnabled={false}>
            <Supramark markdown="other" />
          </RecoverableScrollView>
        </ScrollRecoveryProvider>
      </DocumentSelectionSurface>
    );
  });
  const scroll = id => renderer.root.findAllByType('scroll').find(s => s.props.testID === id).props.scrollEnabled;
  const [first, outer, second] = renderer.root.findAllByType(Renderer).map(node => node.props.selection);
  return { first, outer, second, scroll, surface: renderer.root.findByType('view').props };
}

test('iOS keeps a selection through handle contact and release, then clears on a background tap', async () => {
  const { first, surface } = await renderSelectionHost('ios');
  const clearSelection = mock();
  first.onHandleReady({ clearSelection });
  const event = { nativeEvent: {} };
  const start = () => surface.onTouchStartCapture(event);
  const end = () => surface.onTouchEnd(event);
  start();
  await act(async () => first.onGestureActiveChange(true));
  first.onSelectionChange(range);
  await act(async () => first.onGestureActiveChange(false));
  end();
  start();
  expect(clearSelection).not.toHaveBeenCalled();
  await act(async () => first.onGestureActiveChange(true));
  await act(async () => first.onGestureActiveChange(false));
  end();
  expect(clearSelection).not.toHaveBeenCalled();
  // A responder grant can arrive before touch capture.
  await act(async () => first.onGestureActiveChange(true));
  start();
  await act(async () => first.onGestureActiveChange(false));
  end();
  expect(clearSelection).not.toHaveBeenCalled();
  start();
  surface.onTouchMoveCapture(event);
  end();
  expect(clearSelection).not.toHaveBeenCalled();
  start();
  surface.onTouchCancelCapture(event);
  end();
  expect(clearSelection).not.toHaveBeenCalled();
  start();
  end();
  expect(clearSelection).toHaveBeenCalledTimes(1);
});

test.each(['ios', 'android'])('%s locks only ancestor scroll views while dragging', async os => {
  const { first, second, scroll } = await renderSelectionHost(os);
  expect(first.toolbar).toBe(os === 'android');
  expect(first.longPress).not.toBe(false);
  first.onSelectionChange(range);
  expect(scroll('inner')).not.toBe(false);
  await act(async () => first.onGestureActiveChange(true));
  expect(renderer.root.findByType('flat-list').props.scrollEnabled).toBe(false);
  expect(scroll('inner')).toBe(false);
  expect(scroll('outer')).toBe(false);
  expect(scroll('sibling')).not.toBe(false);
  await act(async () => first.onGestureActiveChange(false));
  expect(scroll('inner')).not.toBe(false);
  expect(renderer.root.findByType('flat-list').props.scrollEnabled).not.toBe(false);
  expect(scroll('outer')).not.toBe(false);
  await act(async () => second.onGestureActiveChange(true));
  await act(async () => second.onGestureActiveChange(false));
  expect(scroll('disabled')).toBe(false);
});

test('a second document keeps its ancestor locked when the first drag ends', async () => {
  const { first, outer, scroll } = await renderSelectionHost('android');
  await act(async () => first.onGestureActiveChange(true));
  await act(async () => outer.onGestureActiveChange(true));
  await act(async () => first.onGestureActiveChange(false));
  expect(scroll('inner')).not.toBe(false);
  expect(scroll('outer')).toBe(false);
  await act(async () => outer.onGestureActiveChange(false));
  expect(scroll('outer')).not.toBe(false);
});

test('macOS still clears on primary mouse down and ignores a secondary click', async () => {
  const { first, surface } = await renderSelectionHost('macos');
  const clearSelection = mock();
  first.onHandleReady({ clearSelection });
  first.onSelectionChange(range);
  surface.onTouchStartCapture({ nativeEvent: { button: 2 } });
  expect(clearSelection).not.toHaveBeenCalled();
  surface.onTouchStartCapture({ nativeEvent: { button: 0 } });
  expect(clearSelection).toHaveBeenCalledTimes(1);
});

describe('scroll viewport', () => {
  let frame;
  const requestFrame = globalThis.requestAnimationFrame;
  async function subscribe(viewport, listener) {
    let detach;
    await act(async () => { detach = viewport.subscribe(listener); });
    return detach;
  }
  function flushFrame() {
    const next = frame;
    frame = undefined;
    next?.();
  }
  beforeEach(() => {
    globalThis.requestAnimationFrame = callback => {
      expect(frame).toBeUndefined();
      frame = callback;
      return 1;
    };
  });
  afterEach(() => {
    frame = undefined;
    globalThis.requestAnimationFrame = requestFrame;
  });

  for (const [os, Markdown] of [['macos', Supramark], ['windows', WindowsSupramark], ['ios', Supramark], ['android', Supramark]]) {
    test(`${os} publishes document-relative ranges after positioning and tracks reflow without measuring on scroll`, async () => {
      Platform.OS = os;
      const inner = {};
      const measureLayout = mock((target, done) => {
        expect(target).toBe(inner);
        done(0, 900, 400, 1200);
      });
      const scroll = mock();
      const ref = React.createRef();
      const list = { getScrollResponder: () => ({ getInnerViewRef: () => inner }) };
      const skipped = Symbol('skipped');
      const initial = mock(() => 'delivered').mockReturnValueOnce(skipped);
      await act(async () => {
        renderer = create(
          <GuestFlatList ref={ref} rowIds={['a']} initialScrollPosition="end"
            onInitialScrollComplete={initial} onScroll={scroll}>
            <Markdown markdown="Diagram" theme="light" sourceState="complete" />
          </GuestFlatList>,
          { createNodeMock: node => node.type === 'flat-list' ? list : { measureLayout } }
        );
      });
      expect(ref.current).toBe(list);
      const props = renderer.root.findByType('flat-list').props;
      const received = mock();
      const viewport = renderer.root.findByType(Renderer).props.viewport;
      expect(viewport).toBeDefined();
      const unsubscribe = await subscribe(viewport, received);
      props.onLayout({ nativeEvent: { layout: { height: 500 } } });
      flushFrame();
      expect(received).not.toHaveBeenCalled();
      expect(props.onInitialScrollComplete({ x: 0, y: 500 })).toBe(skipped);
      flushFrame();
      expect(received).not.toHaveBeenCalled();
      expect(props.onInitialScrollComplete({ x: 0, y: 1500 })).toBe('delivered');
      flushFrame();
      expect(received).toHaveBeenLastCalledWith({ top: 600, bottom: 1100 });
      const measured = measureLayout.mock.calls.length;
      const event = { nativeEvent: { contentOffset: { y: 800 }, layoutMeasurement: { height: 500 } } };
      props.onScroll(event);
      expect(scroll).toHaveBeenCalledWith(event);
      expect(received).toHaveBeenLastCalledWith({ top: -100, bottom: 400 });
      expect(measureLayout).toHaveBeenCalledTimes(measured);
      measureLayout.mockImplementation((_, done) => done(0, 1100, 410, 1400));
      props.onLayout({ nativeEvent: { layout: { height: 300 } } });
      await Promise.resolve();
      props.onContentSizeChange(410, 2500);
      flushFrame();
      expect(received).toHaveBeenLastCalledWith({ top: -300, bottom: 0 });
      expect(measureLayout).toHaveBeenCalledTimes(measured + 1);
      unsubscribe();
      props.onContentSizeChange(410, 2600);
      flushFrame();
      expect(measureLayout).toHaveBeenCalledTimes(measured + 1);
    });
  }

  test.each(hosts)('%s keeps a streaming document mounted and rejects stale diagram measurements', async (name, Host) => {
    Platform.OS = name === 'windows' ? 'windows' : 'macos';
    const pending = [];
    const mockNode = node => node.type === 'flat-list'
      ? { getScrollResponder: () => ({ getInnerViewRef: () => ({}) }) }
      : { measureLayout: (_, done, fail) => pending.push({ done, fail }) };
    const update = (markdown, sourceState = 'streaming') => act(async () => {
      const view = <GuestFlatList rowIds={['reply']}>
        <Host markdown={markdown} sourceState={sourceState} />
      </GuestFlatList>;
      if (renderer) renderer.update(view);
      else renderer = create(view, { createNodeMock: mockNode });
    });
    await update('prefix');
    const document = renderer.root.findByType(Renderer);
    const { viewport, scheduleDocumentParse } = document.props;
    const list = () => renderer.root.findByType('flat-list').props;
    list().onLayout({ nativeEvent: { layout: { height: 400 } } });
    const ranges = mock();
    const stop = await subscribe(viewport, ranges);
    flushFrame();
    await update('prefix with a closed diagram');
    expect(renderer.root.findByType(Renderer)).toBe(document);
    expect(document.props.viewport).toBe(viewport);
    expect(document.props.scheduleDocumentParse).toBe(scheduleDocumentParse);
    list().onRowLayout('reply', { y: 900 });
    flushFrame();
    list().onScroll({ nativeEvent: { contentOffset: { y: 200 }, layoutMeasurement: { height: 400 } } });
    pending[1].done(0, 900);
    pending[0].done(0, 0);
    expect(ranges.mock.calls).toEqual([[{ top: -700, bottom: -300 }]]);
    stop();
    await update('prefix with a closed diagram and another fence', 'complete');
    const second = mock();
    const detach = await subscribe(viewport, second);
    expect(second).not.toHaveBeenCalled();
    flushFrame();
    detach();
    pending.at(-1).done(0, 100);
    expect(second).not.toHaveBeenCalled();
    expect(document.props.sourceState).toBe('complete');
  });

  async function movingList() {
    Platform.OS = 'macos';
    const measureLayout = mock((_, done) => done(0, 100, 800, 2000));
    const onScroll = mock();
    await act(async () => {
      renderer = create(
        <GuestFlatList rowIds={['a']} onScroll={onScroll}>
          <Supramark markdown="diagram" sourceState="complete" />
        </GuestFlatList>,
        { createNodeMock: node => node.type === 'flat-list' ? { getInnerViewRef: () => ({}) } : { measureLayout } }
      );
    });
    const viewport = renderer.root.findByType(Renderer).props.viewport;
    const list = renderer.root.findByType('flat-list').props;
    list.onLayout({ nativeEvent: { layout: { height: 500 } } });
    const scroll = y => list.onScroll({ nativeEvent: {
      contentOffset: { y }, layoutMeasurement: { height: 500 },
    } });
    return { measureLayout, onScroll, viewport, list, scroll };
  }

  test('only opt in to macOS retention once the list actually has deferred content', async () => {
    const { viewport } = await movingList();
    const list = () => renderer.root.findByType('flat-list').props;
    expect(list().retainedRowLimit).toBe(0);
    expect(list().unmeasuredRowLimit).toBeUndefined();
    const stop = await subscribe(viewport, mock());
    flushFrame();
    expect(list().retainedRowLimit).toBe(4);
    expect(list().unmeasuredRowLimit).toBe(2);
    stop();
    // A displayed SVG unsubscribes. Retain the row for the return trip.
    expect(list().retainedRowLimit).toBe(4);
  });

  test('macOS keeps dispatching scroll events but only publishes the latest diagram range after a fling', async () => {
    const { measureLayout, onScroll, viewport, list, scroll } = await movingList();
    const received = mock();
    const stop = await subscribe(viewport, received);
    flushFrame();
    scroll(5);
    expect(received).toHaveBeenLastCalledWith({ top: -95, bottom: 405 });
    received.mockClear();
    scroll(310);
    scroll(780);
    scroll(370);
    list.onRowLayout('a', { y: 150 });
    flushFrame();
    expect(onScroll).toHaveBeenCalledTimes(4);
    expect(received).not.toHaveBeenCalled();
    expect(measureLayout).toHaveBeenCalledTimes(1);
    measureLayout.mockImplementation((_, done) => done(0, 150, 800, 2000));
    await Bun.sleep(150);
    flushFrame();
    expect(received.mock.calls).toEqual([[{ top: 220, bottom: 720 }]]);
    stop();
  });

  test('macOS delays charts arriving mid-fling and discards work for retired rows', async () => {
    const { measureLayout, viewport, scroll } = await movingList();
    scroll(1);
    scroll(500);
    const old = mock();
    const stop = await subscribe(viewport, old);
    flushFrame();
    stop();
    const live = mock();
    const done = await subscribe(viewport, live);
    scroll(900);
    expect(measureLayout).not.toHaveBeenCalled();
    await Bun.sleep(150);
    flushFrame();
    expect(old).not.toHaveBeenCalled();
    expect(live.mock.calls).toEqual([[{ top: 800, bottom: 1300 }]]);
    done();
  });

  test('macOS coalesces layout already queued when the direction changes', async () => {
    const { measureLayout, viewport, scroll } = await movingList();
    const received = mock();
    const stop = await subscribe(viewport, received);
    scroll(5);
    scroll(500);
    flushFrame();
    expect(measureLayout).not.toHaveBeenCalled();
    await Bun.sleep(45);
    scroll(200);
    await Bun.sleep(50);
    flushFrame();
    expect(received).not.toHaveBeenCalled();
    await Bun.sleep(110);
    flushFrame();
    expect(received.mock.calls).toEqual([[{ top: 100, bottom: 600 }]]);
    stop();
  });

  test('macOS cancels a pending chart refresh on unmount', async () => {
    const { measureLayout, viewport, scroll } = await movingList();
    const stop = await subscribe(viewport, mock());
    flushFrame();
    scroll(0);
    scroll(800);
    await act(async () => { renderer.unmount(); });
    await Bun.sleep(150);
    flushFrame();
    expect(measureLayout).toHaveBeenCalledTimes(1);
    stop();
  });

  test('discrete moves and slow scrolling do not queue a delayed redraw', async () => {
    const { viewport, scroll } = await movingList();
    const received = mock();
    const stop = await subscribe(viewport, received);
    flushFrame();
    received.mockClear();
    scroll(900);
    scroll(908);
    scroll(917);
    expect(received).toHaveBeenCalledTimes(3);
    expect(received).toHaveBeenLastCalledWith({ top: 817, bottom: 1317 });
    stop();
  });

  test('a missing scroll content ref falls back to eager rendering', async () => {
    Platform.OS = 'macos';
    await act(async () => {
      renderer = create(
        <ScrollRecoveryProvider tabId="tab" scrollViewComponent="scroll">
          <RecoverableScrollView><Supramark markdown="diagram" /></RecoverableScrollView>
        </ScrollRecoveryProvider>, { createNodeMock: () => ({}) }
      );
    });
    const document = renderer.root.findByType(Renderer);
    const unsubscribe = document.props.viewport.subscribe(mock());
    await act(async () => {
      renderer.root.findByType('scroll').props.onLayout({ nativeEvent: { layout: { height: 300 } } });
      flushFrame();
    });
    expect(document.props.viewport).toBeUndefined();
    unsubscribe();
  });

  test.each(['ios', 'android'])('%s keeps static content outside a scroll view independent', async os => {
    Platform.OS = os;
    await act(async () => {
      renderer = create(<Supramark markdown="diagram" />);
    });
    expect(renderer.root.findByType(Renderer).props.viewport).toBeUndefined();
  });
});
