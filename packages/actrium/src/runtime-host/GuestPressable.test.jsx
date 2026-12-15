import { expect, test, mock } from 'bun:test';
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

test('Windows Guest restores the outline when Tab enters from the shell after a click', async () => {
  const previous = globalThis.IS_REACT_ACT_ENVIRONMENT;
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  let renderer;
  try {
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
    function focus(button, target) {
      const event = { currentTarget: target, target };
      surface.props.onFocusCapture(event);
      button.props.onFocus(event);
    }

    await act(async () => {
      surface.props.onPointerDownCapture(pointer);
      focus(file, 1);
      surface.props.onPointerUpCapture(pointer);
      surface.props.onPointerUp(pointer);
    });
    expect(indicators()).toHaveLength(0);
    await act(async () => file.props.onBlur({ currentTarget: 1, target: 1 }));
    // The shell receives the Tab keydown, so the Guest sees only focus.
    await act(async () => focus(file, 1));
    expect(indicators()).toHaveLength(1);

    await act(async () => surface.props.onPointerDownCapture(pointer));
    expect(indicators()).toHaveLength(0);
    await act(async () => {
      surface.props.onPointerCancelCapture(pointer);
      file.props.onBlur({ currentTarget: 1, target: 1 });
      focus(search, 2);
    });
    expect(indicators()).toHaveLength(1);
    await act(async () => {
      surface.props.onPointerDownCapture(pointer);
      surface.props.onPointerUpCapture(pointer);
      surface.props.onKeyDown({ nativeEvent: { key: 'Tab', shiftKey: true } });
    });
    expect(indicators()[0].props.style).toMatchObject({ left: 2, right: 2, top: 2, bottom: 2 });
  } finally {
    await act(async () => renderer?.unmount());
    globalThis.IS_REACT_ACT_ENVIRONMENT = previous;
  }
});
