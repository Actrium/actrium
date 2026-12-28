import React from 'react';
import { Platform, type View } from 'react-native';
import type { ScrollViewProps, ScrollEvent } from 'keel/host/preset';

type LayoutEvent = Parameters<NonNullable<ScrollViewProps['onLayout']>>[0];
type Content = { getInnerViewRef?(): View | null };
type ScrollRef = Content & { getScrollResponder?(): Content | null };
type Document = {
  measure: (root: View | null) => void;
  publish: (offset: number, height: number) => void;
};

function createViewport(waitForEnd: boolean) {
  const documents = new Set<Document>();
  let ready = !waitForEnd;
  let offset = 0;
  let height = 0;
  let scroll: ScrollRef | null = null;
  let pending = false;

  function refresh() {
    if (!ready || !height || !documents.size || pending) return;
    pending = true;
    // A streamed chunk can resize multiple rows and their container in one frame.
    requestAnimationFrame(() => {
      pending = false;
      if (!documents.size) return;
      const content = scroll?.getScrollResponder?.() ?? scroll;
      const inner = content?.getInnerViewRef?.() ?? null;
      for (const doc of documents) doc.measure(inner);
    });
  }

  return {
    attach(value: ScrollRef | null) {
      scroll = value;
      if (value) refresh();
    },
    register(doc: Document) {
      documents.add(doc);
      refresh();
      return () => { documents.delete(doc); };
    },
    publish(doc: Document) { if (!pending) doc.publish(offset, height); },
    refresh,
    position(point: { y: number }) {
      ready = true;
      offset = point.y;
      refresh();
    },
    layout(event: LayoutEvent) {
      height = event.nativeEvent.layout.height;
      refresh();
    },
    scroll(event: ScrollEvent) {
      const { contentOffset, layoutMeasurement } = event.nativeEvent;
      offset = contentOffset.y;
      height = layoutMeasurement.height;
      if (!ready || pending) return;
      for (const doc of documents) doc.publish(offset, height);
    },
  };
}

type Viewport = ReturnType<typeof createViewport>;
export const DiagramViewportContext = React.createContext<Viewport | null>(null);

function observe<T extends unknown[]>(callback: unknown, update: (...args: T) => void) {
  return (...args: T) => {
    const result = typeof callback === 'function' ? callback(...args) : undefined;
    // A retired Keel row generation returns a symbol instead of delivering the event.
    if (typeof result !== 'symbol') update(...args);
    return result;
  };
}

export function useDiagramScroll<T>(
  ref: React.ForwardedRef<T>, props: Record<string, unknown>, enabled: boolean
) {
  const os: string = Platform.OS;
  const desktop = os === 'macos' || os === 'windows';
  const waitForEnd = props.initialScrollPosition === 'end';
  const viewport = React.useMemo(() => desktop && enabled ? createViewport(waitForEnd) : null,
    [desktop, enabled, waitForEnd]);
  const attach = React.useCallback((value: T | null) => {
    viewport?.attach(value as ScrollRef | null);
    if (typeof ref === 'function') ref(value);
    else if (ref) ref.current = value;
  }, [ref, viewport]);
  if (!viewport) return { viewport, events: { ref } };
  return {
    viewport,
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
