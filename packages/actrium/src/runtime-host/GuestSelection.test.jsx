import { expect, test, mock, afterEach } from 'bun:test';
import React from 'react';
import { act, create } from 'react-test-renderer';

const command = mock();
mock.module('react-native', () => ({
  Platform: { OS: 'windows' },
  View: 'view',
  DeviceEventEmitter: {}, NativeModules: {},
  UIManager: { dispatchViewManagerCommand: command }, findNodeHandle: () => 7,
}));
const { GuestSelectionSurface } = await import('../../../../windows/rnw/GuestSelection');
const { DocumentSelectionContext } = await import('./DocumentSelectionSurface');

const previous = globalThis.IS_REACT_ACT_ENVIRONMENT;
let renderer;

afterEach(async () => {
  await act(async () => renderer?.unmount());
  globalThis.IS_REACT_ACT_ENVIRONMENT = previous;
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
