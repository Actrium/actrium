import { expect, test, mock, afterEach } from 'bun:test';
import React from 'react';
import { act, create } from 'react-test-renderer';

const command = mock();
mock.module('react-native', () => ({
  Platform: { OS: 'windows' },
  PlatformColor: name => name,
  View: 'view',
  DeviceEventEmitter: {}, NativeModules: {},
  UIManager: { dispatchViewManagerCommand: command }, findNodeHandle: () => 7,
  Pressable: ({ children, ...props }) => (
    <pressable {...props}>{typeof children === 'function' ? children({ pressed: false }) : children}</pressable>
  ),
}));
const { GuestPressable } = await import('./GuestPressable');
const { GuestSelectionSurface } = await import('../../../../windows/rnw/GuestSelection');
const { DocumentSelectionContext } = await import('./DocumentSelectionSurface');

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
  const surface = renderer.root.findByProps({ collapsable: false });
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
    focus: (button, focusVisible = false) => dispatch(button, 'onFocus', {
      target: button === file ? 1 : 2, nativeEvent: { focusVisible },
    }),
    blur: button => dispatch(button, 'onBlur'),
    key: (key, modifiers = {}) => surface.props.onKeyDown({ nativeEvent: { key, ...modifiers } }),
  };
}

test('a standalone button keeps native focus feedback and its callbacks', async () => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const onFocus = mock();
  const onBlur = mock();
  const onPress = mock();
  await act(async () => {
    renderer = create(
      <GuestPressable onFocus={onFocus} onBlur={onBlur} onPress={onPress}>
        {() => 'Standalone'}
      </GuestPressable>
    );
  });
  const button = renderer.root.findByType('pressable');
  expect(button.props.enableFocusRing).toBeUndefined();
  const event = { currentTarget: 1, target: 1, nativeEvent: { focusVisible: true } };
  await act(async () => button.props.onFocus(event));
  expect(renderer.root.findAllByProps({ pointerEvents: 'none' })).toHaveLength(0);
  expect(button.children).toEqual(['Standalone']);
  await act(async () => { button.props.onPress(event); button.props.onBlur(event); });
  for (const callback of [onFocus, onPress, onBlur]) expect(callback.mock.calls).toEqual([[event]]);
});

test('a managed button disables the native ring even when its inset outline is hidden', async () => {
  const { file, indicators, focus, blur } = await renderGuest();
  await act(async () => focus(file));
  expect(file.props.enableFocusRing).toBe(false);
  expect(indicators()).toHaveLength(0);
  await act(async () => { blur(file); focus(file, true); });
  expect(file.props.enableFocusRing).toBe(false);
  expect(indicators()).toHaveLength(1);
});

test('the Guest wrapper only takes focus to copy a mouse selection', async () => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const write = mock();
  let selection;
  function Document() {
    selection = React.useContext(DocumentSelectionContext);
    return null;
  }
  await act(async () => {
    renderer = create(<GuestSelectionSurface writeText={write}><Document /></GuestSelectionSurface>);
  });
  const root = renderer.root.findByType('view');
  expect(root.props.focusable).toBe(false);
  const handle = { getSelectedText: () => 'note', clearSelection: mock() };
  const pointer = { nativeEvent: { pointerType: 'mouse', button: 0 } };
  await act(async () => {
    selection.update(handle, true);
    root.props.onPointerUp(pointer);
  });
  expect(root.props.focusable).toBe(true);
  expect(command).toHaveBeenCalledWith(7, 'focus', []);
  root.props.onKeyDown({ nativeEvent: { key: 'c', ctrlKey: true } });
  expect(write).toHaveBeenCalledWith('note');
  await act(async () => root.props.onPointerDownCapture(pointer));
  expect(root.props.focusable).toBe(false);
  expect(handle.clearSelection).toHaveBeenCalledTimes(1);
});

test.each(['before', 'after'])('clicking an icon focuses its button %s pointer-up without an outline', async order => {
  const { file, indicators, down, up, press, focus, blur } = await renderGuest();
  await act(async () => down());
  if (order === 'before') await act(async () => focus(file));
  await act(async () => { up(); press(); });
  if (order === 'after') await act(async () => focus(file));
  expect(indicators()).toHaveLength(0);
  await act(async () => blur(file));
  // A pointer-focused button restored by the host remains a pointer focus.
  await act(async () => focus(file));
  expect(indicators()).toHaveLength(0);
  await act(async () => blur(file));
  // Tab from the shell sends no keydown to the Guest.
  await act(async () => focus(file, true));
  expect(indicators()).toHaveLength(1);
});

test('programmatic focus after a submit has no outline even after keyboard navigation', async () => {
  const { file, search, focus, blur, indicators } = await renderGuest();
  await act(async () => focus(search, true));
  expect(indicators()).toHaveLength(1);
  await act(async () => { blur(search); focus(file); });
  expect(indicators()).toHaveLength(0);
});

test('restoring keyboard focus keeps the outline across repeated blur and focus', async () => {
  const { file, focus, blur, indicators } = await renderGuest();
  for (let i = 0; i < 3; i++) {
    await act(async () => focus(file, true));
    expect(indicators()).toHaveLength(1);
    await act(async () => blur(file));
    expect(indicators()).toHaveLength(0);
  }
});

test('clicking an already focused button does not suppress the next keyboard entry', async () => {
  const { file, indicators, down, up, press, focus, blur } = await renderGuest();
  await act(async () => focus(file, true));
  await act(async () => { down(); up(); press(); });
  expect(indicators()).toHaveLength(0);
  await act(async () => blur(file));
  await act(async () => focus(file, true));
  expect(indicators()).toHaveLength(1);
});

test('release outside the button does not claim a later Tab from the shell', async () => {
  const { file, indicators, down, up, focus } = await renderGuest();
  // RNW sends pointer-up to the original target but does not activate the button.
  await act(async () => { down(); up(); });
  await act(async () => focus(file, true));
  expect(indicators()).toHaveLength(1);
});

test('pointer cancellation ends the gesture before keyboard entry', async () => {
  const { file, indicators, down, cancel, focus } = await renderGuest();
  await act(async () => { down(); cancel(); focus(file, true); });
  expect(indicators()).toHaveLength(1);
});

test('Shift+Tab advances from a pointer activation to another button', async () => {
  const { file, search, indicators, down, up, press, key, focus, blur } = await renderGuest();
  await act(async () => focus(search, true));
  await act(async () => { down(); up(); press(); key('Tab', { shiftKey: true }); blur(search); focus(file, true); });
  expect(indicators()[0].props.style).toMatchObject({ left: 2, right: 2, top: 2, bottom: 2 });
});

test('Enter and tab switching do not reveal an outline, local Tab on the same button does', async () => {
  const { file, down, up, focus, key, indicators } = await renderGuest();
  await act(async () => { down(); up(); focus(file); key('Enter'); key('Tab', { ctrlKey: true }); });
  expect(indicators()).toHaveLength(0);
  await act(async () => key('Tab'));
  expect(indicators()).toHaveLength(1);
});

test('a pointer activation only claims focus for its own button', async () => {
  const { search, indicators, down, up, press, focus } = await renderGuest();
  await act(async () => { down(); up(); press(); focus(search, true); });
  expect(indicators()).toHaveLength(1);
});
