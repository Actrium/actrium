import { afterAll, afterEach, expect, mock, spyOn, test } from 'bun:test';
import React, { act } from 'react';
import * as RealKeelHost from 'keel/host';
import type { GuestSpeechOptions } from './use-guest-speech';

type Style = Record<string, unknown>;
type EngineInstance = {
  loadCalls: Record<string, unknown>[];
  updateCalls: Record<string, unknown>[];
  destroyed: boolean;
  config: Record<string, unknown>;
  registered: Record<string, React.ComponentType<Record<string, unknown>>>;
};

const flattenStyle = (style: unknown): Style => {
  if (Array.isArray(style)) {
    return style.reduce<Style>((result, item) => ({ ...result, ...flattenStyle(item) }), {});
  }
  if (style && typeof style === 'object') return style as Style;
  return {};
};

const resolvedPadding = (style: unknown) => {
  const flat = flattenStyle(style);
  const all = typeof flat.padding === 'number' ? flat.padding : 0;
  const vertical = typeof flat.paddingVertical === 'number' ? flat.paddingVertical : all;
  const horizontal = typeof flat.paddingHorizontal === 'number' ? flat.paddingHorizontal : all;
  return {
    top: typeof flat.paddingTop === 'number' ? flat.paddingTop : vertical,
    bottom: typeof flat.paddingBottom === 'number' ? flat.paddingBottom : vertical,
    left: typeof flat.paddingLeft === 'number' ? flat.paddingLeft : horizontal,
    right: typeof flat.paddingRight === 'number' ? flat.paddingRight : horizontal,
  };
};

const engines: EngineInstance[] = [];
let renderedContent: React.ReactElement | null = null;
let fakeEngineActive = false;

class FakeEngine {
  loadCalls: Record<string, unknown>[] = [];
  updateCalls: Record<string, unknown>[] = [];
  destroyed = false;
  config: Record<string, unknown> = {};
  registered: Record<string, React.ComponentType<Record<string, unknown>>> = {};

  constructor() {
    engines.push(this as unknown as EngineInstance);
  }

  register(components: Record<string, React.ComponentType<Record<string, unknown>>>) {
    this.registered = { ...this.registered, ...components };
  }

  createReceiver() {}

  getReceiver() {
    return { render: () => renderedContent };
  }

  async loadBundle(_script: string, props: Record<string, unknown>) {
    this.loadCalls.push(props);
    this.config = { ...props };
  }

  updateConfig(config: Record<string, unknown>) {
    this.updateCalls.push(config);
    this.config = { ...this.config, ...config };
  }

  on() {
    return () => {};
  }

  destroy() {
    this.destroyed = true;
  }
}

class MockNativeEventEmitter {
  addListener() {
    return { remove() {} };
  }
}

const selectPlatform = (options: { ios?: unknown; default?: unknown }) =>
  options.ios ?? options.default;
const platformColor = (name: string) => name;
const createStyles = <T,>(styles: T) => styles;
let currentColorScheme: 'light' | 'dark' | null = 'light';

mock.module('react-native', () => ({
  Platform: { OS: 'ios', select: selectPlatform },
  PlatformColor: platformColor,
  NativeModules: {},
  NativeEventEmitter: MockNativeEventEmitter,
  DeviceEventEmitter: { addListener: () => ({ remove() {} }) },
  StyleSheet: {
    create: createStyles,
    flatten: flattenStyle,
    hairlineWidth: 1,
  },
  useColorScheme: () => currentColorScheme,
  ActivityIndicator: 'activity-indicator',
  Image: 'image',
  Pressable: 'pressable',
  ScrollView: 'scroll-view',
  Switch: 'switch',
  Text: 'text',
  TextInput: 'text-input',
  View: 'view',
}));

function EngineProxy(...args: unknown[]) {
  if (!fakeEngineActive) return Reflect.construct(RealKeelHost.Engine, args);
  return new FakeEngine();
}

mock.module('keel/host', () => ({
  ...RealKeelHost,
  Engine: EngineProxy as unknown as typeof RealKeelHost.Engine,
}));

mock.module('keel/host/preset', () => ({
  FlatList: 'preset-flat-list',
  ScrollView: 'preset-scroll-view',
  Switch: 'preset-switch',
  Text: 'preset-text',
  TextInput: 'preset-text-input',
  View: 'preset-view',
}));

fakeEngineActive = true;
const { StandaloneGuestApp, GuestOverlayLayer } = await import('./StandaloneGuestApp');
const { createGuestMenuComponents } = await import('./guest-menu');
const { AttachmentPreview } = await import('./AttachmentPreview');

const { create } = require('react-test-renderer') as {
  create(element: React.ReactElement): {
    root: {
      findByProps(props: Record<string, unknown>): {
        props: Record<string, unknown>;
        parent: { props: Record<string, unknown>; children: unknown[] } | null;
      };
      findAllByProps(props: Record<string, unknown>): { props: Record<string, unknown> }[];
    };
    update(element: React.ReactElement): void;
    unmount(): void;
  };
};

const manifest = JSON.stringify({
  schemaVersion: 1,
  keelApi: '1.0',
  guestEntry: 'index.js',
  imports: [],
  hostModules: {},
  components: [],
});

const snapshot = JSON.stringify({
  schemaVersion: 1,
  revision: 1,
  subject: {
    publisher: 'actrium',
    program: 'safe-area-test',
    majorVersion: 1,
    packageDigest: 'sha256:test',
  },
  audience: 'third_party',
  declaredCapabilities: [],
  grants: {},
  platform: {},
  session: { generation: 1, state: 'active', allowedCapabilities: [] },
});

const tab = {
  id: 'tab-safe-area',
  title: 'Safe Area Guest',
  backgroundColor: '#ffffff',
  guestScript: 'globalThis.__guest = true;',
  legacyActrBridge: true,
  capabilityManifestJSON: manifest,
  capabilitySnapshotJSON: snapshot,
  permissions: [],
  optionalPermissions: [],
  reloadKey: 1,
};

const previousActEnvironment = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT;
let renderer: ReturnType<typeof create> | undefined;

afterAll(() => {
  fakeEngineActive = false;
  mock.restore();
});

afterEach(() => {
  if (renderer) {
    act(() => renderer?.unmount());
    renderer = undefined;
  }
  engines.length = 0;
  renderedContent = null;
  currentColorScheme = 'light';
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = previousActEnvironment;
});

async function renderGuest(
  safeAreaInsets: { top?: number; right?: number; bottom?: number; left?: number },
  content: React.ReactElement,
) {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  renderedContent = content;
  const element = (insets: typeof safeAreaInsets) => (
    <StandaloneGuestApp
      tab={tab}
      containerWidth={390}
      containerHeight={844}
      safeAreaInsets={insets}
    />
  );
  await act(async () => {
    renderer = create(element(safeAreaInsets));
  });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  expect(renderer).toBeDefined();
  return renderer!;
}

test('default safe-area padding preserves a single-root Guest View spacing', async () => {
  const guestRoot = React.createElement('view', {
    testID: 'guest-root',
    style: { flex: 1, padding: 16, paddingBottom: 12 },
  });
  const guest = await renderGuest({ top: 59, bottom: 94 }, guestRoot);

  const root = guest.root.findByProps({ testID: 'guest-root' });
  expect(flattenStyle(root.props.style)).toEqual({ flex: 1, padding: 16, paddingBottom: 12 });
  const rootPadding = resolvedPadding(root.props.style);
  const insetPadding = resolvedPadding(root.parent?.props.style);
  expect({
    top: rootPadding.top + insetPadding.top,
    right: rootPadding.right + insetPadding.right,
    bottom: rootPadding.bottom + insetPadding.bottom,
    left: rootPadding.left + insetPadding.left,
  }).toEqual({ top: 75, right: 16, bottom: 106, left: 16 });
});

test('default safe-area padding preserves percentage Guest spacing', async () => {
  const guestRoot = React.createElement('view', {
    testID: 'guest-root',
    style: { flex: 1, paddingLeft: '5%', paddingTop: 16 },
  });
  const guest = await renderGuest({ top: 59, bottom: 94 }, guestRoot);

  const root = guest.root.findByProps({ testID: 'guest-root' });
  expect(flattenStyle(root.props.style)).toEqual({ flex: 1, paddingLeft: '5%', paddingTop: 16 });
  expect(resolvedPadding(root.parent?.props.style)).toEqual({
    top: 59,
    right: 0,
    bottom: 94,
    left: 0,
  });
});

test('inset-only updates change padding without destroying the Guest or its state', async () => {
  function DraftInput() {
    const [value, setValue] = React.useState('');
    return React.createElement('text-input', {
      testID: 'guest-input',
      value,
      onChangeText: setValue,
    });
  }
  const guestRoot = React.createElement(
    'view',
    { testID: 'guest-root', style: { flex: 1, padding: 16 } },
    React.createElement(DraftInput),
  );
  const guest = await renderGuest({ top: 0, bottom: 0 }, guestRoot);
  const engine = engines[0]!;

  const input = guest.root.findByProps({ testID: 'guest-input' });
  act(() => {
    (input.props.onChangeText as (value: string) => void)('unsaved draft');
  });
  expect(guest.root.findByProps({ testID: 'guest-input' }).props.value).toBe('unsaved draft');

  await act(async () => {
    guest.update(
      <StandaloneGuestApp
        tab={tab}
        containerWidth={390}
        containerHeight={844}
        safeAreaInsets={{ top: 59, bottom: 94 }}
      />,
    );
  });

  const root = guest.root.findByProps({ testID: 'guest-root' });
  expect(flattenStyle(root.props.style)).toEqual({ flex: 1, padding: 16 });
  expect(resolvedPadding(root.parent?.props.style)).toEqual({
    top: 59,
    right: 0,
    bottom: 94,
    left: 0,
  });
  expect(guest.root.findByProps({ testID: 'guest-input' }).props.value).toBe('unsaved draft');
  expect(engines).toHaveLength(1);
  expect(engine.loadCalls).toHaveLength(1);
  expect(engine.destroyed).toBe(false);
  expect(engine.updateCalls).toContainEqual({
    safeAreaInsets: { top: 59, right: 0, bottom: 94, left: 0 },
    contentInsets: { top: 59, bottom: 94 },
  });
});

test('attachment preview header and bottom controls stay inside the safe area', async () => {
  const close = mock(() => {});
  const copy = mock(() => {});
  const preview = { fileId: 'image-1', name: 'photo.png', uri: 'file:///tmp/photo.png' };
  const insets = { top: 59, right: 0, bottom: 94, left: 0 };
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

  await act(async () => {
    renderer = create(
      React.createElement(
        GuestOverlayLayer,
        { insets },
        React.createElement(AttachmentPreview, { preview, Markdown: undefined, copy, close }),
      ),
    );
  });

  const layer = renderer!.root.findByProps({ testID: 'guest-overlay-layer' });
  expect(flattenStyle(layer.props.style)).toEqual({
    position: 'absolute',
    top: 59,
    right: 0,
    bottom: 94,
    left: 0,
  });
  const header = renderer!.root.findByProps({ testID: 'preview-header' });
  expect(flattenStyle(header.props.style).minHeight).toBe(52);
  expect(renderer!.root.findByProps({ testID: 'preview-tools' })).toBeDefined();
  const closeButton = renderer!.root.findByProps({ testID: 'preview-close' });
  act(() => {
    (closeButton.props.onPress as () => void)();
  });
  expect(close).toHaveBeenCalledTimes(1);
});

test('starting and stopping dictation keeps the Guest alone in the full content area', async () => {
  const speech = await import('./use-guest-speech');
  const useSpeech = speech.useGuestSpeech;
  let session!: ReturnType<typeof useSpeech>;
  const options: GuestSpeechOptions = {
    recognize: (_input, _signal, _interim, controls) => new Promise(resolve => {
      controls!.onStarted(() => resolve({ text: 'hello' }));
    }),
  };
  const hook = spyOn(speech, 'useGuestSpeech').mockImplementation(() => {
    session = useSpeech(true, options);
    return session;
  });
  try {
    const guest = await renderGuest({}, React.createElement('view', { testID: 'guest-root' }));
    const root = guest.root.findByProps({ testID: 'guest-root' });
    const renders = hook.mock.calls.length;
    const onState = mock();
    let result!: ReturnType<typeof session.request>;
    act(() => { result = session.request({ locale: 'en-US' }, undefined, onState); });
    expect(onState).toHaveBeenCalledWith({ state: 'recording' });
    expect(root.parent?.children).toHaveLength(1);
    expect(root.parent?.children[0]).toBe(root);
    expect(flattenStyle(root.parent?.props.style).flex).toBe(1);
    await act(async () => { await session.stop(); });
    expect(await result).toEqual({ text: 'hello' });
    expect(hook).toHaveBeenCalledTimes(renders);
  } finally {
    hook.mockRestore();
  }
});

test('StandaloneGuestApp mounts overlay controls inside the safe area', async () => {
  const guestRoot = React.createElement('view', {
    testID: 'guest-root',
    style: { flex: 1 },
  });
  const guest = await renderGuest({ top: 59, bottom: 94 }, guestRoot);
  const layer = guest.root.findByProps({ testID: 'guest-overlay-layer' });
  expect(flattenStyle(layer.props.style)).toEqual({
    position: 'absolute',
    top: 59,
    right: 0,
    bottom: 94,
    left: 0,
  });
});

test('a Guest handling vertical insets keeps only horizontal Host padding', async () => {
  const guestRoot = React.createElement('view', {
    testID: 'guest-root',
    handlesVerticalSafeArea: true,
  });
  const guest = await renderGuest({ top: 59, bottom: 94, left: 12, right: 8 }, guestRoot);
  const root = guest.root.findByProps({ testID: 'guest-root' });
  expect(resolvedPadding(root.parent?.props.style)).toEqual({ top: 0, bottom: 0, left: 12, right: 8 });
  expect(engines[0]!.loadCalls[0]).toMatchObject({ contentInsets: { top: 59, bottom: 94 } });
});

test('loads Guest bundle with dark colorScheme when Host is in dark mode', async () => {
  currentColorScheme = 'dark';
  const guestRoot = React.createElement('view', { testID: 'guest-root', style: { flex: 1 } });
  await renderGuest({ top: 0, bottom: 0 }, guestRoot);

  expect(engines).toHaveLength(1);
  expect(engines[0]!.loadCalls[0]).toMatchObject({ colorScheme: 'dark' });
  expect(engines[0]!.config.colorScheme).toBe('dark');
});

test('colorScheme updates push into the live Engine without destroying Guest state', async () => {
  currentColorScheme = 'light';
  function DraftInput() {
    const [value, setValue] = React.useState('');
    return React.createElement('text-input', {
      testID: 'guest-input',
      value,
      onChangeText: setValue,
    });
  }
  const guestRoot = React.createElement(
    'view',
    { testID: 'guest-root', style: { flex: 1 } },
    React.createElement(DraftInput),
  );
  const guest = await renderGuest({ top: 0, bottom: 0 }, guestRoot);
  const engine = engines[0]!;
  expect(engine.loadCalls[0]).toMatchObject({ colorScheme: 'light' });

  const input = guest.root.findByProps({ testID: 'guest-input' });
  act(() => {
    (input.props.onChangeText as (value: string) => void)('keep draft across theme toggle');
  });

  currentColorScheme = 'dark';
  await act(async () => {
    guest.update(
      <StandaloneGuestApp
        tab={tab}
        containerWidth={390}
        containerHeight={844}
        safeAreaInsets={{ top: 0, bottom: 0 }}
      />,
    );
  });

  expect(engines).toHaveLength(1);
  expect(engine.loadCalls).toHaveLength(1);
  expect(engine.destroyed).toBe(false);
  expect(engine.updateCalls).toContainEqual({ colorScheme: 'dark' });
  expect(engine.config.colorScheme).toBe('dark');
  expect(guest.root.findByProps({ testID: 'guest-input' }).props.value).toBe('keep draft across theme toggle');
});

test('Select inside StandaloneGuestApp matches the Guest root background when Guest overrides Host colorScheme', async () => {
  currentColorScheme = 'dark';
  const menus = createGuestMenuComponents('tab-safe-area', 1, () => {}, {
    show: async () => null,
  })!;
  const guestRoot = React.createElement(
    'view',
    { testID: 'guest-root', style: { flex: 1, backgroundColor: '#ffffff' } },
    React.createElement(menus.Select, {
      testID: 'guest-select',
      options: [{ value: 'zh', label: 'Chinese' }],
      value: 'zh',
      onValueChange: () => {},
    }),
  );

  const guest = await renderGuest({ top: 0, bottom: 0 }, guestRoot);
  const pressables = guest.root.findAllByProps({ testID: 'guest-select', accessibilityRole: 'combobox' });
  expect(pressables).toHaveLength(1);
  expect(flattenStyle(pressables[0]!.props.style).backgroundColor).toBe('#f1f3f5');
});

test('a renderer crash reports once and replaces raw details with its reference', async () => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  const { TabErrorBoundary } = await import('./ActrErrorPage');
  const { createReporter } = await import('./diagnostics');
  const reports: string[] = [];
  const report = createReporter('tab', 'actr://example.com/app', {
    reportError: (_, json) => { reports.push(JSON.parse(json).errorId); },
  });
  function Broken(): never { throw new Error('private render failure'); }
  await act(async () => {
    renderer = create(<TabErrorBoundary report={report}><Broken /></TabErrorBoundary>);
  });
  expect(reports).toHaveLength(1);
  expect(renderer!.root.findByProps({ selectable: true }).props.children).toBe(reports[0]);
  expect(renderer!.root.findAllByProps({ children: 'private render failure' })).toHaveLength(0);
});

test('text editing keeps the draft after a failed save and refreshes the source after retry', async () => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  let attempts = 0;
  const place = mock(async (_session: number, _top: number | null) => {});
  const save = mock(async (_session: number) => {
    if (++attempts === 1) throw new Error('File changed on disk');
    return 'edited source';
  });
  const preview = { fileId: 'text', name: 'a.txt', text: '', kind: 'text' as const,
    openExternal: async () => {}, editor: { place, save } };
  const copy = mock((_text: string) => {});
  const button = (testID: string) => renderer!.root.findByProps({ testID });
  const press = (testID: string) => act(async () => { await (button(testID).props.onPress as () => void)(); });
  await act(async () => {
    renderer = create(React.createElement(AttachmentPreview, { preview, close: mock(() => {}), copy }));
  });
  await press('preview-edit');
  await act(async () => {
    (button('preview-editor').props.onLayout as (event: unknown) => void)({ nativeEvent: { layout: { y: 52, height: 330, width: 500 } } });
  });
  const session = place.mock.calls[0]![0];
  expect(place).toHaveBeenCalledWith(session, 52);
  await press('preview-save');
  expect(renderer!.root.findByProps({ children: 'File changed on disk' })).toBeDefined();
  expect(place).toHaveBeenCalledTimes(1);
  await press('preview-save');
  expect(save).toHaveBeenCalledWith(session);
  expect(place).toHaveBeenLastCalledWith(session, null);
  expect(renderer!.root.findByProps({ children: 'edited source' })).toBeDefined();
  await press('preview-copy');
  expect(copy).toHaveBeenCalledWith('edited source');
  await press('preview-edit');
  await press('preview-cancel');
  expect(save).toHaveBeenCalledTimes(2);
  expect(renderer!.root.findByProps({ children: 'edited source' })).toBeDefined();
});
