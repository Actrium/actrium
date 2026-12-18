import { afterEach, beforeEach, expect, mock, test } from 'bun:test';
import React, { act } from 'react';
import { create } from 'react-test-renderer';
import { createMarkdownParseScheduler } from './markdown-parse-scheduler.mjs';

// Exercise the patched renderer and scheduler with only the platform and parser stubbed.
mock.module('react-native', () => ({
  Text: 'text', View: 'view', Pressable: 'pressable', Image: 'image', ScrollView: 'scroll',
  ActivityIndicator: 'spinner', TouchableOpacity: 'touchable', Linking: { openURL: mock(async () => {}) }, Dimensions: {},
  StyleSheet: { create: styles => styles, flatten: style => style },
  Platform: { OS: 'macos', select: options => options.default },
}));
mock.module('react-native-svg', () => ({ SvgXml: 'svg', SvgAst: 'svg', parse: mock() }));
mock.module('@goaskaway/supramark-rn-selection', () => ({
  SelectableBlock: 'block', SelectableInlineObject: 'inline', SelectionRoot: 'selection',
  linearizeDocument: mock(), SelectionToolbarHost: 'toolbar', SelectionUIContext: React.createContext(null),
}));
const renderDiagram = mock(async () => ({ success: false, payload: 'No native engine in tests' }));
mock.module('@goaskaway/supramark-engines/rn', () => ({
  createReactNativeDiagramEngine: () => ({ render: renderDiagram }),
}));
mock.module('@goaskaway/supramark-engines', () => ({ getSvgViewBoxSize: mock() }));
const core = await import('@goaskaway/supramark-core/rn');
const parse = mock();
mock.module('@goaskaway/supramark-core', () => ({ ...core, parse }));
const { Supramark } = await import('@goaskaway/supramark-rn');

let tree;
let schedule;
let previous;
beforeEach(() => {
  previous = globalThis.IS_REACT_ACT_ENVIRONMENT;
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  schedule = createMarkdownParseScheduler()();
  parse.mockReset();
});

afterEach(async () => {
  await act(async () => tree?.unmount());
  tree = undefined;
  globalThis.IS_REACT_ACT_ENVIRONMENT = previous;
});

const doc = value => ({ type: 'root', children: [{ type: 'paragraph', children: [{ type: 'text', value }] }] });

test('publishes streaming prefixes, coalesces updates and clears replaced text', async () => {
  const first = Promise.withResolvers();
  const last = Promise.withResolvers();
  const replacement = Promise.withResolvers();
  parse.mockReturnValueOnce(first.promise).mockReturnValueOnce(last.promise).mockReturnValueOnce(replacement.promise);
  const update = markdown => act(async () => {
    const view = <Supramark markdown={markdown} sourceState="streaming" scheduleDocumentParse={schedule} />;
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
  const { Linking } = await import('react-native');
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
