import { afterEach, beforeEach, expect, mock, test } from 'bun:test';
import React, { act } from 'react';
import { create } from 'react-test-renderer';
import { createMarkdownParseScheduler } from './markdown-parse-scheduler.mjs';

// Exercise the patched renderer and scheduler with only the platform and parser stubbed.
mock.module('react-native', () => ({
  UIManager: {}, findNodeHandle: () => null,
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
const { Supramark } = await import('@goaskaway/supramark-rn');

mock.module('./supramark-runtime', () => ({}));
mock.module('keel/host/preset', () => ({ InitialScrollContent: ({ children }) => children }));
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
