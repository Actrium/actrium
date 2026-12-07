import { afterEach, beforeEach, expect, test } from 'bun:test';
import React, { act } from 'react';

type Offset = { x: number; y: number };
type ScrollInstance = {
  props: {
    contentOffset?: Offset;
    onScroll: (event: { nativeEvent: { contentOffset: Offset } }) => void;
  };
};
type Renderer = {
  root: { findByType(type: string): ScrollInstance };
  unmount(): void;
};
const { create } = require('react-test-renderer') as {
  create(element: React.ReactElement): Renderer;
};
const reports: { tabId: string; scrollOffsets: Record<string, Offset> }[] = [];

const MockScrollView = React.forwardRef<unknown, { children?: React.ReactNode }>((props, ref) => {
  React.useImperativeHandle(ref, () => ({}));
  return React.createElement('scroll-view', props);
});
const reportViewState = (report: (typeof reports)[number]) => {
  reports.push(report);
};

function render(element: React.ReactElement): Renderer {
  let renderer: Renderer | undefined;
  act(() => {
    renderer = create(element);
  });
  if (!renderer) throw new Error('The test renderer was not created.');
  return renderer;
}

const testGlobals = globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT?: boolean };
let previousActEnvironment: boolean | undefined;
beforeEach(() => {
  previousActEnvironment = testGlobals.IS_REACT_ACT_ENVIRONMENT;
  testGlobals.IS_REACT_ACT_ENVIRONMENT = true;
});
afterEach(() => {
  testGlobals.IS_REACT_ACT_ENVIRONMENT = previousActEnvironment;
});

test('a stable recovery key restores the saved offset after a remount', async () => {
  const { RecoverableScrollView, ScrollRecoveryProvider } = await import('./scroll-recovery');
  const scrollViewComponent = MockScrollView as unknown as React.ComponentProps<
    typeof ScrollRecoveryProvider
  >['scrollViewComponent'];
  let savedOffsets: Record<string, Offset> = {};
  const first = render(
    <ScrollRecoveryProvider
      tabId='tab-1'
      scrollOffsets={{}}
      scrollViewComponent={scrollViewComponent}
      reportViewState={reportViewState}
    >
      <RecoverableScrollView recoveryKey='conversation' />
    </ScrollRecoveryProvider>
  );

  const scrollView = first.root.findByType('scroll-view');
  act(() => {
    scrollView.props.onScroll({ nativeEvent: { contentOffset: { x: 0, y: 180 } } });
  });
  act(() => first.unmount());
  expect(reports).toEqual([
    { tabId: 'tab-1', scrollOffsets: { conversation: { x: 0, y: 180 } } },
  ]);
  savedOffsets = reports[0].scrollOffsets;

  const second = render(
    <ScrollRecoveryProvider
      tabId='tab-1'
      scrollOffsets={savedOffsets}
      scrollViewComponent={scrollViewComponent}
      reportViewState={reportViewState}
    >
      <RecoverableScrollView recoveryKey='conversation' />
    </ScrollRecoveryProvider>
  );
  expect(second.root.findByType('scroll-view').props.contentOffset).toEqual({ x: 0, y: 180 });
  act(() => second.unmount());
});
