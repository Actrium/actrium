import { expect, test, mock, afterEach } from 'bun:test';
import React from 'react';
import { act, create } from 'react-test-renderer';

mock.module('react-native', () => ({
  Platform: { OS: 'windows' },
  PlatformColor: name => name,
  View: 'view',
  DeviceEventEmitter: {}, NativeModules: {}, UIManager: {}, findNodeHandle: () => null,
  Pressable: ({ children, ...props }) => (
    <pressable {...props}>{typeof children === 'function' ? children({ pressed: false }) : children}</pressable>
  ),
}));
const { GuestPressable } = await import('./GuestPressable');
const { GuestSelectionSurface } = await import('../../../../windows/rnw/GuestSelection');

const previous = globalThis.IS_REACT_ACT_ENVIRONMENT;
let renderer;

afterEach(async () => {
  await act(async () => renderer?.unmount());
  globalThis.IS_REACT_ACT_ENVIRONMENT = previous;
});

async function renderGuest() {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  await act(async () => {
    renderer = create(
      <GuestSelectionSurface>
        <GuestPressable>File</GuestPressable>
        <GuestPressable>{() => 'Search'}</GuestPressable>
      </GuestSelectionSurface>
    );
  });
  const surface = renderer.root.findByProps({ focusable: true });
  const [file, search] = renderer.root.findAllByType('pressable');
  const indicators = () => renderer.root.findAllByProps({ pointerEvents: 'none' });
  const pointer = { target: 3, nativeEvent: { pointerType: 'mouse', button: 0 } };
  function dispatch(button, eventName, event) {
    const currentTarget = button === file ? 1 : 2;
    const target = event ?? { target: currentTarget };
    surface.props[eventName + 'Capture']?.(target);
    button.props[eventName + 'Capture']?.({ ...target, currentTarget });
    button.props[eventName]?.({ ...target, currentTarget });
    surface.props[eventName]?.(target);
  }
  return {
    file, search, indicators,
    down: () => dispatch(file, 'onPointerDown', pointer),
    up: () => dispatch(file, 'onPointerUp', pointer),
    press: () => dispatch(file, 'onPress', { ...pointer, nativeEvent: { changedTouches: [pointer] } }),
    cancel: () => dispatch(file, 'onPointerCancel', pointer),
    focus: button => dispatch(button, 'onFocus'),
    blur: button => dispatch(button, 'onBlur'),
    tab: () => surface.props.onKeyDown({ nativeEvent: { key: 'Tab', shiftKey: true } }),
  };
}

test.each(['before', 'after'])('clicking an icon focuses its button %s pointer-up without an outline', async order => {
  const { file, indicators, down, up, press, focus, blur } = await renderGuest();
  await act(async () => down());
  if (order === 'before') await act(async () => focus(file));
  await act(async () => { up(); press(); });
  if (order === 'after') await act(async () => focus(file));
  expect(indicators()).toHaveLength(0);
  await act(async () => blur(file));
  // Tab from the shell sends no keydown to the Guest.
  await act(async () => focus(file));
  expect(indicators()).toHaveLength(1);
});

test('clicking an already focused button does not suppress the next keyboard entry', async () => {
  const { file, indicators, down, up, press, focus, blur } = await renderGuest();
  await act(async () => focus(file));
  await act(async () => { down(); up(); press(); });
  expect(indicators()).toHaveLength(0);
  await act(async () => blur(file));
  await act(async () => focus(file));
  expect(indicators()).toHaveLength(1);
});

test('release outside the button does not claim a later Tab from the shell', async () => {
  const { file, indicators, down, up, focus } = await renderGuest();
  // RNW sends pointer-up to the original target but does not activate the button.
  await act(async () => { down(); up(); });
  await act(async () => focus(file));
  expect(indicators()).toHaveLength(1);
});

test('pointer cancellation ends the gesture before keyboard entry', async () => {
  const { file, indicators, down, cancel, focus } = await renderGuest();
  await act(async () => { down(); cancel(); focus(file); });
  expect(indicators()).toHaveLength(1);
});

test('Shift+Tab overrides an outstanding pointer focus request', async () => {
  const { file, search, indicators, down, up, press, tab, focus, blur } = await renderGuest();
  await act(async () => focus(search));
  await act(async () => { down(); up(); press(); tab(); blur(search); focus(file); });
  expect(indicators()[0].props.style).toMatchObject({ left: 2, right: 2, top: 2, bottom: 2 });
});

test('a pointer activation only claims focus for its own button', async () => {
  const { search, indicators, down, up, press, focus } = await renderGuest();
  await act(async () => { down(); up(); press(); focus(search); });
  expect(indicators()).toHaveLength(1);
});
