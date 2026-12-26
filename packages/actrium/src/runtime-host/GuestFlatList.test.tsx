import { afterEach, expect, mock, test } from 'bun:test';
import React, { act } from 'react';

const forwardRefSpy = mock();
let platformOS = 'android';

mock.module('react-native', () => ({
  Platform: {
    get OS() {
      return platformOS;
    },
  },
}));

mock.module('keel/host/preset', () => ({
  FlatList: React.forwardRef((props: Record<string, unknown>, ref) => {
    forwardRefSpy(props, ref);
    return React.createElement('preset-flat-list', props);
  }),
}));

const { create } = require('react-test-renderer') as {
  create(element: React.ReactElement): { unmount(): void };
};
const testGlobals = globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT?: boolean };
const previousActEnvironment = testGlobals.IS_REACT_ACT_ENVIRONMENT;

afterEach(() => {
  forwardRefSpy.mockClear();
  platformOS = 'android';
  testGlobals.IS_REACT_ACT_ENVIRONMENT = previousActEnvironment;
});

test.each([
  ['android', false],
  ['ios', false],
  ['macos', true],
  ['windows', false],
])('forwards virtualization props with nativeEndFollowing=%s on %s', async (os, expected) => {
  platformOS = os;
  testGlobals.IS_REACT_ACT_ENVIRONMENT = true;
  const { GuestFlatList } = await import('./GuestFlatList');
  const data = [{ id: '1' }];
  const renderItem = () => null;
  const ref = React.createRef<unknown>();

  let renderer: { unmount(): void } | undefined;
  act(() => {
    renderer = create(React.createElement(GuestFlatList, { data, renderItem, testID: 'messages', ref }));
  });

  const [props, forwardedRef] = forwardRefSpy.mock.calls[0]!;
  expect(props).toMatchObject({ data, renderItem, testID: 'messages', nativeEndFollowing: expected, windowedRows: os !== 'windows' });
  expect(props.retainedRowLimit).toBe(0);
  expect(props.unmeasuredRowLimit).toBeUndefined();
  expect(forwardedRef).toBe(ref);
  act(() => renderer?.unmount());
});
