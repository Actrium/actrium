import { expect, test, mock } from 'bun:test';
import React from 'react';
import { act, create } from 'react-test-renderer';

mock.module('react-native', () => ({
  Platform: { OS: 'windows' },
  PlatformColor: name => name,
  View: 'view',
  Pressable: ({ children, ...props }) => (
    <pressable {...props}>{typeof children === 'function' ? children({ pressed: false }) : children}</pressable>
  ),
}));
const { GuestPressable, GuestKeyboardFocus } = await import('./GuestPressable');

test('Windows Guest shows a full focus outline only during keyboard navigation', async () => {
  const previous = globalThis.IS_REACT_ACT_ENVIRONMENT;
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  let renderer;
  try {
    const buttons = <>
      <GuestPressable>File</GuestPressable>
      <GuestPressable>{() => 'Search'}</GuestPressable>
    </>;
    const render = keyboard => (
      <GuestKeyboardFocus.Provider value={keyboard}>{buttons}</GuestKeyboardFocus.Provider>
    );
    await act(async () => { renderer = create(render(false)); });
    const [file, search] = renderer.root.findAllByType('pressable');
    const indicators = () => renderer.root.findAllByProps({ pointerEvents: 'none' });
    const focus = { currentTarget: 1, target: 1 };
    await act(async () => {
      file.props.onFocus(focus);
    });
    expect(indicators()).toHaveLength(0);
    await act(async () => {
      renderer.update(render(true));
      file.props.onBlur(focus);
      search.props.onFocus(focus);
    });
    expect(indicators()).toHaveLength(1);
    expect(indicators()[0].props.style).toMatchObject({ left: 2, right: 2, top: 2, bottom: 2 });
    await act(async () => renderer.update(render(false)));
    expect(indicators()).toHaveLength(0);
  } finally {
    await act(async () => renderer?.unmount());
    globalThis.IS_REACT_ACT_ENVIRONMENT = previous;
  }
});
