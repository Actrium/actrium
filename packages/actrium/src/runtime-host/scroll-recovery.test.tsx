import { afterEach, beforeEach, expect, mock, test } from 'bun:test';
import React, { act } from 'react';

mock.module('react-native', () => ({ Platform: { OS: 'windows' } }));

type Offset = { x: number; y: number };
type ScrollInstance = {
  props: {
    contentOffset?: Offset;
    onScroll: (event: { nativeEvent: { contentOffset: Offset; layoutMeasurement: { height: number } } }) => void;
  };
};
type Renderer = {
  root: {
    findByType(type: string): ScrollInstance;
    findAllByType(type: string): ScrollInstance[];
  };
  unmount(): void;
};
const { create } = require('react-test-renderer') as {
  create(element: React.ReactElement): Renderer;
};
const reports: {
  tabId: string; windowId?: string; reloadKey?: number; scrollOffsets: Record<string, Offset>;
}[] = [];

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
  reports.length = 0;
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
      windowId='window-1'
      reloadKey={7}
      scrollOffsets={{}}
      scrollViewComponent={scrollViewComponent}
      reportViewState={reportViewState}
    >
      <RecoverableScrollView recoveryKey='conversation' />
    </ScrollRecoveryProvider>
  );

  const scrollView = first.root.findByType('scroll-view');
  act(() => {
    scrollView.props.onScroll({ nativeEvent: { layoutMeasurement: { height: 400 }, contentOffset: { x: 0, y: 180 } } });
  });
  act(() => first.unmount());
  expect(reports).toEqual([
    {
      tabId: 'tab-1', windowId: 'window-1', reloadKey: 7,
      scrollOffsets: { conversation: { x: 0, y: 180 } },
    },
  ]);
  savedOffsets = reports[0].scrollOffsets;

  const second = render(
    <ScrollRecoveryProvider
      tabId='tab-1'
      windowId='window-1'
      reloadKey={8}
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

test('repeated test IDs do not restore or report a shared offset', async () => {
  const { RecoverableScrollView, ScrollRecoveryProvider } = await import('./scroll-recovery');
  const scrollViewComponent = MockScrollView as unknown as React.ComponentProps<
    typeof ScrollRecoveryProvider
  >['scrollViewComponent'];
  const renderer = render(
    <ScrollRecoveryProvider
      tabId='tab-1'
      scrollOffsets={{ 'sent-attachments': { x: 0, y: 240 } }}
      scrollViewComponent={scrollViewComponent}
      reportViewState={reportViewState}
    >
      <RecoverableScrollView testID='sent-attachments' />
      <RecoverableScrollView testID='sent-attachments' />
    </ScrollRecoveryProvider>
  );
  const scrollViews = renderer.root.findAllByType('scroll-view');

  expect(scrollViews.map((view) => view.props.contentOffset)).toEqual([undefined, undefined]);
  act(() => {
    scrollViews[0].props.onScroll({ nativeEvent: { layoutMeasurement: { height: 400 }, contentOffset: { x: 0, y: 160 } } });
  });
  act(() => renderer.unmount());
  expect(reports).toEqual([]);
});
