import React from 'react';
import type { View } from 'react-native';
import type { ScrollViewProps, ScrollEvent } from 'keel/host/preset';

type LayoutEvent = Parameters<NonNullable<ScrollViewProps['onLayout']>>[0];
type Content = { getInnerViewRef?(): View | null };
type ScrollRef = Content & { getScrollResponder?(): Content | null };
type ViewportSubscriber = {
  measure: (root: View | null) => void;
  publish: (offset: number, height: number, width: number) => void;
};

function measureSubscribers(scroll: ScrollRef | null, subscribers: Set<ViewportSubscriber>) {
  if (!subscribers.size) return;
  const content = scroll?.getScrollResponder?.() ?? scroll;
  const inner = content?.getInnerViewRef?.() ?? null;
  for (const subscriber of subscribers) subscriber.measure(inner);
}

// A rapid pass through a diagram should not mount its SVG tree on the main thread.
// Wait for a short stretch below the speed threshold, including slow scrolling.
function createFlingGate(resume: () => void) {
  const settleMs = 80;
  const screensPerSecond = 4;
  let last: number | undefined;
  let until = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  function waiting() {
    if (timer !== undefined) return true;
    const remaining = until - performance.now();
    if (remaining <= 0) return false;
    timer = setTimeout(() => {
      timer = undefined;
      if (!waiting()) resume();
    }, Math.ceil(remaining));
    return true;
  }
  return {
    waiting,
    sample(delta: number, height: number) {
      const now = performance.now();
      const elapsed = last === undefined ? Infinity : Math.max(16, now - last);
      last = now;
      if (height > 0 && Math.abs(delta) * 1000 > screensPerSecond * height * elapsed) {
        until = now + settleMs;
      }
    },
    dispose() {
      clearTimeout(timer);
      timer = undefined;
      last = undefined;
      until = 0;
    },
  };
}

// Keep measurements and range publication in sync even when the next scroll
// arrives between a layout callback and the frame that measures the document.
function createViewportScheduler(deferOnFling: boolean, measure: () => void) {
  let frame: number | undefined;
  const gate = deferOnFling ? createFlingGate(refresh) : null;
  const waiting = () => frame !== undefined || gate?.waiting();
  function refresh() {
    if (waiting()) return;
    frame = requestAnimationFrame(() => {
      frame = undefined;
      if (!gate?.waiting()) measure();
    });
  }
  return {
    refresh,
    waiting,
    sample: gate?.sample,
    dispose() {
      gate?.dispose();
      if (frame !== undefined) cancelAnimationFrame(frame);
      frame = undefined;
    },
  };
}

function createViewport(waitForEnd: boolean, onFirstSubscription?: () => void) {
  const subscribers = new Set<ViewportSubscriber>();
  let ready = !waitForEnd;
  let offset = 0;
  let size = { width: 0, height: 0 };
  let scroll: ScrollRef | null = null;
  const scheduler = createViewportScheduler(!!onFirstSubscription, () => measureSubscribers(scroll, subscribers));

  function refresh() {
    if (ready && size.height && subscribers.size) scheduler.refresh();
  }

  return {
    dispose: scheduler.dispose,
    attach(value: ScrollRef | null) {
      scroll = value;
      if (value) refresh();
    },
    register(doc: ViewportSubscriber) {
      onFirstSubscription?.();
      onFirstSubscription = undefined;
      subscribers.add(doc);
      refresh();
      return () => { subscribers.delete(doc); };
    },
    publish(doc: ViewportSubscriber) {
      if (!scheduler.waiting()) doc.publish(offset, size.height, size.width);
    },
    refresh,
    position(point: { y: number }) {
      ready = true;
      offset = point.y;
      refresh();
    },
    layout(event: LayoutEvent) {
      size = event.nativeEvent.layout;
      refresh();
    },
    scroll(event: ScrollEvent) {
      const { contentOffset, layoutMeasurement } = event.nativeEvent;
      if (ready) scheduler.sample?.(contentOffset.y - offset, layoutMeasurement.height);
      offset = contentOffset.y;
      size = layoutMeasurement;
      if (!ready || !subscribers.size || scheduler.waiting()) return;
      for (const doc of subscribers) doc.publish(offset, size.height, size.width);
    },
  };
}

type Viewport = ReturnType<typeof createViewport>;
export const ScrollViewportContext = React.createContext<Viewport | null>(null);

function observe<T extends unknown[]>(callback: unknown, update: (...args: T) => void) {
  return (...args: T) => {
    const result = typeof callback === 'function' ? callback(...args) : undefined;
    // A retired Keel row generation returns a symbol instead of delivering the event.
    if (typeof result !== 'symbol') update(...args);
    return result;
  };
}

export function useScrollViewport<T>(
  ref: React.ForwardedRef<T>,
  props: Record<string, unknown>,
  enabled: boolean,
  deferOnFling = false,
) {
  const waitForEnd = props.initialScrollPosition === 'end';
  // Once mounted, a chart unsubscribes. Keep the policy for subsequent returns to the row.
  const [hasDeferredContent, setHasDeferredContent] = React.useState(false);
  const viewport = React.useMemo(() => enabled
    ? createViewport(waitForEnd, deferOnFling ? () => setHasDeferredContent(true) : undefined)
    : null,
    [enabled, waitForEnd, deferOnFling]);
  React.useLayoutEffect(() => viewport?.dispose, [viewport]);
  const attach = React.useCallback((value: T | null) => {
    viewport?.attach(value as ScrollRef | null);
    if (typeof ref === 'function') ref(value);
    else if (ref) ref.current = value;
  }, [ref, viewport]);
  if (!viewport) return { viewport, hasDeferredContent: false, events: { ref } };
  return {
    viewport,
    hasDeferredContent,
    events: {
      ref: attach,
      onLayout: observe(props.onLayout, viewport.layout),
      ...(Array.isArray(props.rowIds) && { onRowLayout: observe(props.onRowLayout, viewport.refresh) }),
      onContentSizeChange: observe(props.onContentSizeChange, viewport.refresh),
      onScroll: observe(props.onScroll, viewport.scroll),
      onInitialScrollComplete: observe(props.onInitialScrollComplete, viewport.position),
    },
  };
}
