import { afterEach, expect, mock, test } from 'bun:test';
import React from 'react';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';

let hostColorScheme: 'light' | 'dark' | null = 'light';

mock.module('react-native', () => ({
  NativeModules: {},
  Pressable: 'pressable',
  Text: 'text',
  View: 'view',
  useColorScheme: () => hostColorScheme,
}));

mock.module('./guest-svg-renderer', () => ({
  Svg: 'guest-svg',
}));

const {
  createGuestMenuComponents,
  createGuestSurfaceView,
  GuestColorSchemeContext,
  inferColorSchemeFromBackground,
  inferGuestSurfaceColorScheme,
} = await import('./guest-menu');

type Style = Record<string, unknown>;
const flattenStyle = (style: unknown): Style => {
  if (Array.isArray(style)) {
    return style.reduce<Style>((acc, entry) => ({ ...acc, ...flattenStyle(entry) }), {});
  }
  if (style && typeof style === 'object') return style as Style;
  return {};
};

const PRESSABLE_TYPE = 'pressable' as unknown as React.ElementType;
const GUEST_SVG_TYPE = 'guest-svg' as unknown as React.ElementType;

const findPressableByTestID = (root: ReactTestRenderer['root'], testID: string) => {
  const match = root.findAllByType(PRESSABLE_TYPE).find((node) => node.props.testID === testID);
  if (!match) throw new Error(`Missing pressable with testID=${testID}`);
  return match;
};

let renderer: ReactTestRenderer | undefined;
const previousActEnv = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT;

afterEach(async () => {
  if (renderer) {
    await act(async () => renderer!.unmount());
    renderer = undefined;
  }
  hostColorScheme = 'light';
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = previousActEnv;
});

test('infers light and dark color schemes from opaque backgrounds while ignoring translucent scrims', () => {
  expect(inferColorSchemeFromBackground('#ffffff')).toBe('light');
  expect(inferColorSchemeFromBackground('#f1f3f5')).toBe('light');
  expect(inferColorSchemeFromBackground('#fff')).toBe('light');
  expect(inferColorSchemeFromBackground('rgb(255, 255, 255)')).toBe('light');
  expect(inferColorSchemeFromBackground('#212123')).toBe('dark');
  expect(inferColorSchemeFromBackground('#1b1b1c')).toBe('dark');
  expect(inferColorSchemeFromBackground('rgba(28, 28, 30, 0.95)')).toBe('dark');

  // Translucent modal backdrops (#RRGGBBAA / rgba with alpha < 0.85) must not override surface theme.
  expect(inferColorSchemeFromBackground('#0f111580')).toBeUndefined();
  expect(inferColorSchemeFromBackground('rgba(0, 0, 0, 0.45)')).toBeUndefined();
  expect(inferColorSchemeFromBackground('transparent')).toBeUndefined();

  const nestedRoot = React.createElement(
    'view',
    { style: { flex: 1 } },
    React.createElement('view', { style: [{ flex: 1 }, { backgroundColor: '#212123' }] }),
  );
  expect(inferGuestSurfaceColorScheme(nestedRoot)).toBe('dark');
});

test('Select matches a light Guest surface even when Host colorScheme is dark', async () => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  hostColorScheme = 'dark';
  const calls: string[] = [];
  const menus = createGuestMenuComponents('tab-1', 1, () => {}, {
    show: async (_tabId, _reloadKey, contentJSON) => {
      calls.push(contentJSON);
      return 'zh';
    },
  })!;

  await act(async () => {
    renderer = create(
      <GuestColorSchemeContext.Provider value="light">
        <menus.Select
          testID="language-picker"
          options={[{ value: 'zh', label: 'Chinese' }]}
          value="zh"
          onValueChange={() => {}}
        />
      </GuestColorSchemeContext.Provider>,
      {
        createNodeMock: () => ({
          measure: (cb: (x: number, y: number, w: number, h: number, px: number, py: number) => void) =>
            cb(0, 0, 112, 36, 40, 80),
        }),
      },
    );
  });

  const select = findPressableByTestID(renderer!.root, 'language-picker');
  expect(flattenStyle(select.props.style).backgroundColor).toBe('#f1f3f5');
  expect(select.findByType('text').props.style.color).toBe('#0f1115');
  expect(select.findByType(GUEST_SVG_TYPE).props.paths[0].stroke).toBe('#62666b');

  await act(async () => {
    select.props.onPress();
  });
  expect(calls).toHaveLength(1);
  expect(JSON.parse(calls[0]!)).toMatchObject({ component: 'Select', theme: 'light' });
});

test('Select matches a dark Guest surface even when Host colorScheme is light', async () => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  hostColorScheme = 'light';
  const calls: string[] = [];
  const menus = createGuestMenuComponents('tab-1', 1, () => {}, {
    show: async (_tabId, _reloadKey, contentJSON) => {
      calls.push(contentJSON);
      return null;
    },
  })!;

  await act(async () => {
    renderer = create(
      <GuestColorSchemeContext.Provider value="dark">
        <menus.Select
          testID="voice-picker"
          options={[{ value: 'system', label: 'System' }]}
          value="system"
          onValueChange={() => {}}
        />
      </GuestColorSchemeContext.Provider>,
      {
        createNodeMock: () => ({
          measure: (cb: (x: number, y: number, w: number, h: number, px: number, py: number) => void) =>
            cb(0, 0, 112, 36, 40, 120),
        }),
      },
    );
  });

  const select = findPressableByTestID(renderer!.root, 'voice-picker');
  expect(flattenStyle(select.props.style).backgroundColor).toBe('#353638');
  expect(select.findByType('text').props.style.color).toBe('#f5f5f5');
  expect(select.findByType(GUEST_SVG_TYPE).props.paths[0].stroke).toBe('#b3b7bd');

  await act(async () => {
    select.props.onPress();
  });
  expect(JSON.parse(calls[0]!)).toMatchObject({ component: 'Select', theme: 'dark' });
});

test('explicit theme prop and nested opaque GuestSurfaceView override outer theme while ignoring backdrops', async () => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  hostColorScheme = 'dark';
  const SurfaceView = createGuestSurfaceView('view' as unknown as React.ComponentType<{
    style?: unknown;
    children?: React.ReactNode;
  }>);
  const menus = createGuestMenuComponents('tab-1', 1, () => {}, {
    show: async () => null,
  })!;

  await act(async () => {
    renderer = create(
      <SurfaceView style={{ flex: 1, backgroundColor: '#ffffff' }}>
        <SurfaceView style={{ backgroundColor: '#0f111580' }}>
          <SurfaceView style={{ backgroundColor: '#ffffff' }}>
            <menus.Select
              testID="inherited-light"
              options={[{ value: 'a', label: 'A' }]}
              value="a"
              onValueChange={() => {}}
            />
            <menus.Select
              testID="explicit-dark"
              theme="dark"
              options={[{ value: 'a', label: 'A' }]}
              value="a"
              onValueChange={() => {}}
            />
          </SurfaceView>
        </SurfaceView>
      </SurfaceView>,
    );
  });

  const inheritedLight = findPressableByTestID(renderer!.root, 'inherited-light');
  expect(flattenStyle(inheritedLight.props.style).backgroundColor).toBe('#f1f3f5');
  expect(inheritedLight.findByType('text').props.style.color).toBe('#0f1115');

  const explicitDark = findPressableByTestID(renderer!.root, 'explicit-dark');
  expect(flattenStyle(explicitDark.props.style).backgroundColor).toBe('#353638');
  expect(explicitDark.findByType('text').props.style.color).toBe('#f5f5f5');
});
