import React from 'react';
import {
  FlatList,
  type FlatListProps,
  type LayoutChangeEvent,
  type ListRenderItem,
  type NativeScrollEvent,
  type NativeSyntheticEvent,
  Platform,
  ScrollView,
  StyleSheet,
  View,
} from 'react-native';
import type { LayoutEvent, ScrollEvent, ScrollRequest } from '../../../shared/style-types';
import { skippedRowCallback } from '../../receiver/row-callback';

type NativeProps = FlatListProps<string>;
type NativeList = FlatList<string>;
type MountedRows = Map<string, number>;
type RowLayout = LayoutEvent['nativeEvent']['layout'];
type RowLayoutHandler = (id: string, layout: RowLayout) => void;

export interface RowsFlatListProps
  extends Pick<
    NativeProps,
    | 'style'
    | 'contentContainerStyle'
    | 'initialNumToRender'
    | 'keyboardShouldPersistTaps'
    | 'scrollEnabled'
    | 'testID'
  > {
  rowIds: readonly string[];
  renderedRowIds: readonly string[];
  children?: React.ReactNode;
  onRenderRows: (ids: string[]) => void;
  onRowLayout?: RowLayoutHandler;
  initialScrollPosition?: 'start' | 'end';
  onInitialScrollComplete?: (offset: { x: number; y: number }) => void;
  onLayout?: (event: LayoutEvent) => void;
  onContentSizeChange?: (width: number, height: number) => void;
  onScroll?: (event: ScrollEvent) => void;
  scrollToEndOnLayout?: boolean;
  /** Enabled by a Host that supports the native scroll layout prop. */
  nativeEndFollowing?: boolean;
  scrollRequest?: ScrollRequest;
}

const rowLayoutContext = React.createContext<RowLayoutHandler | undefined>(undefined);
const rowKey = (id: string) => id;
const estimatedHeight = 84;
const historyAnchor = { minIndexForVisible: 0 };
const historyBuffer = 2;
const followThreshold = 40;

function RowCell({
  item,
  onLayout,
  onFocusCapture,
  style,
  children,
}: React.ComponentProps<NonNullable<NativeProps['CellRendererComponent']>>) {
  const rowLayout = React.useContext(rowLayoutContext);
  return (
    <View
      collapsable={false}
      style={style}
      {...{ onFocusCapture }}
      onLayout={(event: LayoutChangeEvent) => {
        onLayout?.(event);
        rowLayout?.(item, event.nativeEvent.layout);
      }}
    >
      {children}
    </View>
  );
}

function GuestRow({
  id,
  index,
  children,
  height,
  mount,
}: {
  id: string;
  index: number;
  children?: React.ReactNode;
  height: number;
  mount: (id: string, index?: number) => void;
}) {
  // Publish the new cell positions before the batched request reads the updated row IDs.
  React.useLayoutEffect(() => {
    mount(id, index);
    return () => mount(id);
  }, [id, index, mount]);
  return children ?? <View style={{ height }} />;
}

function requestedRows(mounted: MountedRows, history?: readonly string[]) {
  if (!history) return [...mounted.keys()];
  const ids = new Set<string>();
  for (const [id, index] of mounted) {
    if (history[index] !== id) continue;
    const end = Math.min(history.length, index + historyBuffer + 1);
    for (let i = Math.max(0, index - historyBuffer); i < end; i++) ids.add(history[i]!);
  }
  return [...ids];
}

function useRenderRows({ onRenderRows, rowIds, initialScrollPosition }: RowsFlatListProps) {
  const mounted = React.useRef<MountedRows>(new Map());
  const callback = React.useRef<(() => void) | undefined>(undefined);
  const pending = React.useRef(false);
  const previous = React.useRef<string[] | undefined>([]);
  const schedule = React.useCallback(() => {
    if (pending.current) return;
    pending.current = true;
    queueMicrotask(() => {
      pending.current = false;
      callback.current?.();
    });
  }, []);
  const history = initialScrollPosition === 'end' ? rowIds : undefined;
  React.useLayoutEffect(() => {
    callback.current = () => {
      const ids = requestedRows(mounted.current, history);
      const last = previous.current;
      if (ids.length === last?.length && ids.every((id, i) => id === last[i])) return;
      previous.current = Object.is(onRenderRows(ids), skippedRowCallback) ? undefined : ids;
    };
    if (!previous.current || (history && mounted.current.size)) schedule();
    return () => {
      callback.current = undefined;
    };
  }, [history, onRenderRows, schedule]);
  const mount = React.useCallback(
    (id: string, index?: number) => {
      if (index !== undefined) mounted.current.set(id, index);
      else mounted.current.delete(id);
      schedule();
    },
    [schedule]
  );
  return { mounted, mount };
}

function useGuestRows({ children, renderedRowIds }: RowsFlatListProps) {
  const committed = React.useRef(new Map<string, React.ReactNode>());
  const rows = React.useMemo(() => {
    const content = React.Children.toArray(children);
    // Never pair a partial snapshot by position. Only reuse committed children by ID.
    if (content.length !== renderedRowIds.length) {
      const retained = new Map<string, React.ReactNode>();
      for (const id of renderedRowIds) {
        if (committed.current.has(id)) retained.set(id, committed.current.get(id));
      }
      return retained;
    }
    return new Map(renderedRowIds.map((id, index) => [id, content[index]]));
  }, [children, renderedRowIds]);
  React.useLayoutEffect(() => {
    committed.current = rows;
  }, [rows]);
  return rows;
}

function createRowHeights(estimateHistory: boolean) {
  const measured = new Map<string, number>();
  let total = 0;
  return {
    get(id: string) {
      return (
        measured.get(id) ??
        (estimateHistory && measured.size ? total / measured.size : estimatedHeight)
      );
    },
    set(id: string, height: number) {
      total += height - (measured.get(id) ?? 0);
      measured.set(id, height);
    },
    clear() {
      measured.clear();
      total = 0;
    },
  };
}

function useRowContent(props: RowsFlatListProps) {
  const { mount, mounted } = useRenderRows(props);
  const history = props.initialScrollPosition === 'end';
  const heights = React.useMemo(() => createRowHeights(history), [history]);
  const rows = useGuestRows(props);
  const render: ListRenderItem<string> = React.useCallback(
    ({ item, index }) => (
      <GuestRow key={item} id={item} index={index} height={heights.get(item)} mount={mount}>
        {rows.get(item)}
      </GuestRow>
    ),
    [mount, rows, heights]
  );
  const onRowLayout: RowLayoutHandler = (id, layout) => {
    if (rows.has(id)) heights.set(id, layout.height);
    props.onRowLayout?.(id, layout);
  };
  return { mounted, rows, render, onRowLayout, heights };
}

type Position = { generation: number; first: number; hidden: boolean };
type ListSize = {
  width: number;
  content: number;
  viewport: number;
  offset: number;
  contentReady: boolean;
  scrolledAway: boolean;
  measuredLastId?: string;
  pendingEndId?: string;
};
const unmeasured: ListSize = {
  width: 0,
  content: 0,
  viewport: 0,
  offset: 0,
  contentReady: false,
  scrolledAway: false,
};

function useScrollRequest(
  props: RowsFlatListProps,
  mounted: React.RefObject<MountedRows>,
  list: React.RefObject<NativeList | null>,
  size: React.RefObject<ListSize>,
  position: Position,
  restartAtEnd: () => void
) {
  const lastRequest = React.useRef(-1);
  const { scrollRequest, rowIds } = props;
  const nativeFollow = props.nativeEndFollowing && props.scrollToEndOnLayout;
  React.useLayoutEffect(() => {
    if (
      !scrollRequest ||
      !Number.isSafeInteger(scrollRequest.id) ||
      scrollRequest.id <= lastRequest.current
    )
      return;
    const { target, animated = false } = scrollRequest;
    if (typeof animated !== 'boolean' || (target !== 'end' && !Number.isFinite(target))) return;
    lastRequest.current = scrollRequest.id;
    size.current.pendingEndId = undefined;
    if (position.hidden) return;
    const { content, viewport, offset } = size.current;
    const end = Math.max(0, content - viewport);
    const lastId = rowIds.at(-1);
    if (target === 'end') size.current.scrolledAway = false;
    if (
      target === 'end' &&
      end - offset >= followThreshold &&
      lastId &&
      !mounted.current.has(lastId)
    ) {
      restartAtEnd();
      return;
    }
    // A new tail can arrive before its content size. Sending the old offset
    // after native layout would undo the native view's automatic scroll.
    if (target === 'end' && nativeFollow && lastId && lastId !== size.current.measuredLastId) {
      size.current.pendingEndId = lastId;
      if (offset >= end) return;
    }
    // The native ScrollView infers the axis of scrollToEnd from its bounds.
    // Row lists are vertical even if a child extends beyond the viewport.
    list.current?.scrollToOffset({
      offset: target === 'end' ? end : Math.max(0, target),
      animated,
    });
  }, [list, mounted, nativeFollow, position.hidden, restartAtEnd, rowIds, scrollRequest, size]);
}

function useNextFrame<Args extends unknown[]>(callback: (...args: Args) => void) {
  const pending = React.useRef<Args | undefined>(undefined);
  const latest = React.useRef(callback);
  const frame = React.useRef<number | undefined>(undefined);
  React.useLayoutEffect(() => {
    latest.current = callback;
  }, [callback]);
  React.useLayoutEffect(
    () => () => {
      if (frame.current !== undefined) cancelAnimationFrame(frame.current);
      frame.current = undefined;
    },
    []
  );
  return React.useCallback((...args: Args) => {
    pending.current = args;
    if (frame.current !== undefined) return;
    frame.current = requestAnimationFrame(() => {
      frame.current = undefined;
      const last = pending.current;
      pending.current = undefined;
      if (last) latest.current(...last);
    });
  }, []);
}

function scrollToMeasuredEnd(list: NativeList, offset: number, positioning: boolean) {
  // The native responder can already know about a growing cell before the
  // list's content-size callback publishes the new total to JavaScript.
  const responder = positioning ? null : list.getScrollResponder?.();
  if (responder && 'scrollToEnd' in responder && typeof responder.scrollToEnd === 'function') {
    responder.scrollToEnd({ animated: false });
  } else {
    list.scrollToOffset({ offset, animated: false });
  }
}

function useEndPosition(
  props: RowsFlatListProps,
  mounted: React.RefObject<MountedRows>,
  readyForEnd: boolean
) {
  const first = Math.max(0, props.rowIds.length - (props.initialNumToRender ?? 12));
  const list = React.useRef<NativeList | null>(null);
  const [position, setPosition] = React.useState<Position>(() =>
    props.initialScrollPosition === 'end'
      ? { generation: 0, first, hidden: true }
      : { generation: 0, first: 0, hidden: false }
  );
  const size = React.useRef<ListSize>({ ...unmeasured });

  const reset = React.useCallback((index: number) => {
    size.current = { ...unmeasured, width: size.current.width };
    setPosition((previous) => ({
      generation: previous.generation + 1,
      first: index,
      hidden: true,
    }));
  }, []);
  const schedule = useNextFrame(() => {
    const { content, viewport, contentReady } = size.current;
    const following = position.hidden
      ? readyForEnd
      : !props.nativeEndFollowing && props.scrollToEndOnLayout && !size.current.scrolledAway;
    if (!list.current || !viewport || !contentReady || !following) return;
    // A short list has no offset to move to. Let FlatList fill it from index zero.
    if (position.hidden && position.first && content <= viewport) {
      reset(0);
      return;
    }
    const offset = Math.max(0, content - viewport);
    scrollToMeasuredEnd(list.current, offset, position.hidden);
    if (position.hidden) {
      const result = props.onInitialScrollComplete?.({ x: 0, y: offset });
      if (Object.is(result, skippedRowCallback)) return;
      size.current.offset = offset;
      setPosition({ ...position, hidden: false });
    }
  });

  React.useLayoutEffect(() => {
    // A new commit can restore delivery without changing the tail ID.
    if (position.hidden && readyForEnd) schedule();
  });
  React.useLayoutEffect(() => {
    if (props.scrollToEndOnLayout) size.current.scrolledAway = false;
    else size.current.pendingEndId = undefined;
  }, [props.scrollToEndOnLayout]);
  const restartAtEnd = React.useCallback(() => reset(first), [first, reset]);
  useScrollRequest(props, mounted, list, size, position, restartAtEnd);
  return { list, position, size, schedule };
}

function rowScrollEvent({ nativeEvent }: NativeSyntheticEvent<NativeScrollEvent>): ScrollEvent {
  const { contentOffset, contentSize, layoutMeasurement } = nativeEvent;
  return { nativeEvent: { contentOffset, contentSize, layoutMeasurement } };
}

function measureContent(size: ListSize, height: number, lastId: string | undefined) {
  // A repeated height cannot confirm a new tail. Replacements can grow or shrink.
  if (size.contentReady && size.content === height) return false;
  size.content = height;
  size.contentReady = true;
  size.measuredLastId = lastId;
  const pending = size.pendingEndId;
  size.pendingEndId = undefined;
  return pending !== undefined && pending === lastId;
}

function scrollEvents(
  props: RowsFlatListProps,
  size: React.RefObject<ListSize>,
  heights: ReturnType<typeof createRowHeights>,
  schedule: (() => void) | undefined,
  positioning: boolean,
  list: React.RefObject<NativeList | null>
) {
  const layout = ({ nativeEvent }: LayoutChangeEvent) => {
    const { width, height } = nativeEvent.layout;
    if (size.current.width !== width) heights.clear();
    size.current.width = width;
    size.current.viewport = height;
    props.onLayout?.({ nativeEvent: { layout: nativeEvent.layout } });
    schedule?.();
  };
  const contentLayout = (width: number, height: number) => {
    if (measureContent(size.current, height, props.rowIds.at(-1))) {
      list.current?.scrollToOffset({
        offset: Math.max(0, height - size.current.viewport),
        animated: props.scrollRequest?.animated ?? false,
      });
    }
    props.onContentSizeChange?.(width, height);
    schedule?.();
  };
  const scroll = (event: NativeSyntheticEvent<NativeScrollEvent>) => {
    if (positioning) return;
    const { contentOffset, contentSize, layoutMeasurement } = event.nativeEvent;
    const { y } = contentOffset;
    // Honor wheel scrolling before the Guest's follow state reaches the Host.
    if (contentSize.height - layoutMeasurement.height - y < followThreshold) {
      size.current.scrolledAway = false;
    } else if (y < size.current.offset) {
      size.current.scrolledAway = true;
      size.current.pendingEndId = undefined;
    }
    size.current.offset = y;
    props.onScroll?.(rowScrollEvent(event));
  };
  return { onLayout: layout, onContentSizeChange: contentLayout, onScroll: scroll };
}

const VirtualRows = React.forwardRef<FlatList<unknown>, RowsFlatListProps>((props, ref) => {
  // Opt into the Windows renderer's bounded history tail retention.
  const windowsHistory =
    (Platform.OS as string) === 'windows' && props.initialScrollPosition === 'end';
  const { mounted, rows, render, onRowLayout, heights } = useRowContent(props);
  const lastId = props.rowIds.at(-1);
  const { list, position, size, schedule } = useEndPosition(
    props,
    mounted,
    lastId === undefined || rows.has(lastId)
  );
  const scheduleLayout = props.nativeEndFollowing && !position.hidden ? undefined : schedule;
  const nativeFollow = props.nativeEndFollowing
    ? { actriumScrollToEndOnLayout: !position.hidden && props.scrollToEndOnLayout === true }
    : undefined;
  const rowLayout: RowLayoutHandler = (id, layout) => {
    onRowLayout(id, layout);
    if (id === lastId) scheduleLayout?.();
  };
  const attach = React.useCallback(
    (view: NativeList | null) => {
      list.current = view;
      if (typeof ref === 'function') ref(view as FlatList<unknown> | null);
      else if (ref) ref.current = view as FlatList<unknown> | null;
    },
    [list, ref]
  );
  return (
    <rowLayoutContext.Provider value={rowLayout}>
      <FlatList
        key={position.generation}
        ref={attach}
        data={props.rowIds}
        renderItem={render}
        keyExtractor={rowKey}
        style={position.hidden ? [props.style, { opacity: 0 }] : props.style}
        pointerEvents={position.hidden ? 'none' : undefined}
        scrollEnabled={props.scrollEnabled}
        testID={props.testID}
        contentContainerStyle={props.contentContainerStyle}
        keyboardShouldPersistTaps={props.keyboardShouldPersistTaps}
        scrollEventThrottle={16}
        initialNumToRender={props.initialNumToRender ?? 12}
        initialScrollIndex={position.first || undefined}
        onScrollToIndexFailed={schedule}
        maintainVisibleContentPosition={
          props.initialScrollPosition === 'end' &&
          !position.hidden &&
          props.scrollToEndOnLayout === false
            ? historyAnchor
            : undefined
        }
        nativeID={windowsHistory ? 'keel-history' : undefined}
        windowSize={7}
        removeClippedSubviews={false}
        CellRendererComponent={RowCell}
        {...nativeFollow}
        {...scrollEvents(props, size, heights, scheduleLayout, position.hidden, list)}
      />
    </rowLayoutContext.Provider>
  );
});

// VirtualizedList estimates both spacers from its changing average. In end-positioned
// history this can move every row when a single large document finishes layout.
// Keep one window owned by the Guest and preserve the height of each evicted row.
const historyEstimate = 180;

function historyLayout(ids: readonly string[], measured: Map<string, number>) {
  const positions = new Map(ids.map((id, index) => [id, index]));
  let offsets: number[] = [];
  function offset(index: number) {
    if (!offsets.length) offsets.push(0);
    while (offsets.length <= index) {
      const i = offsets.length - 1;
      offsets.push(offsets[i]! + (measured.get(ids[i]!) ?? historyEstimate));
    }
    return offsets[index]!;
  }
  function indexAt(y: number, end = false) {
    let low = 0;
    let high = ids.length - 1;
    while (low < high) {
      const mid = Math.floor((low + high) / 2);
      const bottom = offset(mid + 1);
      if (bottom < y || (!end && bottom === y)) low = mid + 1;
      else high = mid;
    }
    return low;
  }
  return {
    offset,
    indexAt,
    positions,
    set(id: string, height: number) {
      if (measured.get(id) === height) return;
      measured.set(id, height);
      offsets = [];
    },
    clear() {
      measured.clear();
      offsets = [];
    },
  };
}

type HistoryLayout = ReturnType<typeof historyLayout>;
type HistoryScroll = React.ComponentRef<typeof ScrollView> & {
  getNativeScrollRef?: () => React.ComponentRef<typeof View> | null;
};

type HistoryWindow = {
  inset: number;
  first: number;
  index: number;
  count: number;
  rows: string[];
  pending?: boolean;
};

function requestHistoryRows(window: HistoryWindow, send: RowsFlatListProps['onRenderRows']) {
  window.pending = Object.is(send(window.rows), skippedRowCallback);
  return !window.pending;
}

// Keep half a viewport on either side. Use measured heights for documents
// and the same estimate as the spacers for rows the Guest has not sent yet.
function historyWindow(
  ids: readonly string[],
  layout: HistoryLayout,
  top: number,
  viewport: number
) {
  const count = ids.length;
  const y = Math.max(0, Math.min(top, layout.offset(count) - viewport));
  const first = layout.indexAt(y - viewport / 2);
  const end = layout.indexAt(y + viewport * 1.5, true) + 1;
  const index = layout.indexAt(y);
  return { first, index, inset: y - layout.offset(index), count, rows: ids.slice(first, end) };
}

function useHistoryRange(props: RowsFlatListProps, layout: HistoryLayout, size: ListSize) {
  const { rowIds: ids, onRenderRows, scrollToEndOnLayout } = props;
  const previous = React.useRef<HistoryWindow | undefined>(undefined);
  // A short list can grow without moving the native scroll offset. Keep the
  // reading position or its distance to the tail, even before the next layout.
  React.useLayoutEffect(() => {
    const current = previous.current;
    if (!current) return;
    if (!ids.length) {
      previous.current = undefined;
      return;
    }
    const { first, index, count, rows } = current;
    if (count === ids.length && rows.every((id, i) => ids[first + i] === id)) {
      if (current.pending) requestHistoryRows(current, onRenderRows);
      return;
    }
    const anchor = layout.positions.get(rows[index - first]!) ?? Math.min(ids.length - 1, index);
    // Native anchoring adjusts the offset before the next scroll event. Keep
    // the same offset inside the anchor if a content-size event arrives first.
    const top =
      scrollToEndOnLayout && !size.scrolledAway
        ? layout.offset(ids.length) - size.viewport
        : layout.offset(anchor) + current.inset;
    size.offset = Math.max(0, top);
    previous.current = historyWindow(ids, layout, top, size.viewport);
    const replacement = previous.current.rows;
    if (
      current.pending ||
      rows.length !== replacement.length ||
      rows.some((id, i) => replacement[i] !== id)
    )
      requestHistoryRows(previous.current, onRenderRows);
  }, [ids, layout, onRenderRows, scrollToEndOnLayout, size]);
  return previous;
}

function useHistoryWindow(props: RowsFlatListProps, layout: HistoryLayout, size: ListSize) {
  const { rowIds: ids, onRenderRows } = props;
  const previous = useHistoryRange(props, layout, size);
  const style = StyleSheet.flatten(props.contentContainerStyle);
  const padding = style?.paddingBottom ?? style?.paddingVertical ?? style?.padding;
  return (y: number, content?: number) => {
    if (!ids.length || !size.viewport) return false;
    // The offset and content size come from the same native event. Measuring
    // from the tail tolerates a pending layout change above the viewport.
    const top =
      content === undefined
        ? y
        : layout.offset(ids.length) - (content - y) + (typeof padding === 'number' ? padding : 0);
    const next = historyWindow(ids, layout, top, size.viewport);
    const current = previous.current;
    if (
      current &&
      current.first === next.first &&
      current.rows.length === next.rows.length &&
      current.rows.every((id, i) => id === next.rows[i])
    ) {
      current.index = next.index;
      current.inset = next.inset;
      return !current.pending;
    }
    previous.current = next;
    return requestHistoryRows(previous.current, onRenderRows);
  };
}

function historyCells(
  props: RowsFlatListProps,
  rows: Map<string, React.ReactNode>,
  layout: HistoryLayout
) {
  const children: React.ReactNode[] = [];
  let first = 0;
  const gap = (end: number) => {
    if (end > first)
      children.push(
        <View
          key={`gap-${first}`}
          collapsable={false}
          style={{ height: layout.offset(end) - layout.offset(first) }}
        />
      );
  };
  const indexes = [...rows.keys()]
    .flatMap((id) => {
      const index = layout.positions.get(id);
      return index === undefined ? [] : [index];
    })
    .sort((a, b) => a - b);
  for (const index of indexes) {
    const id = props.rowIds[index]!;
    gap(index);
    first = index + 1;
    children.push(
      <View
        key={`row-${id}`}
        nativeID="keel-history-row"
        removeClippedSubviews={props.rowIds.length > (props.initialNumToRender ?? 12)}
        collapsable={false}
        onLayout={({ nativeEvent }: LayoutChangeEvent) => {
          layout.set(id, nativeEvent.layout.height);
          props.onRowLayout?.(id, nativeEvent.layout);
        }}
      >
        {rows.get(id)}
      </View>
    );
  }
  gap(props.rowIds.length);
  return children;
}

type HistoryTarget = {
  index: number;
  animated?: boolean;
  viewPosition?: number;
  viewOffset?: number;
};
function useHistoryRef(
  ref: React.ForwardedRef<unknown>,
  list: React.RefObject<HistoryScroll | null>,
  ids: readonly string[],
  layout: HistoryLayout,
  size: ListSize,
  refresh: (y: number, content?: number) => void
) {
  React.useImperativeHandle(ref, () => {
    const native = list.current?.getNativeScrollRef?.();
    const scrollToOffset = ({
      offset,
      animated = true,
    }: {
      offset: number;
      animated?: boolean;
    }) => {
      if (!Number.isFinite(offset)) return;
      refresh(offset);
      list.current?.scrollTo({ y: offset, animated });
    };
    const scrollToIndex = (target: HistoryTarget) => {
      const { index, animated, viewPosition = 0, viewOffset = 0 } = target;
      if (!Number.isSafeInteger(index) || index < 0 || index >= ids.length) return;
      const y = layout.offset(index);
      const length = layout.offset(index + 1) - y;
      scrollToOffset({
        offset: Math.max(0, y - viewPosition * (size.viewport - length) - viewOffset),
        animated,
      });
    };
    return {
      scrollToOffset,
      scrollToIndex,
      scrollToItem: ({ item, ...options }: Omit<HistoryTarget, 'index'> & { item: string }) =>
        scrollToIndex({ ...options, index: ids.indexOf(item) }),
      scrollTo: (options: { x?: number; y?: number; animated?: boolean }) =>
        list.current?.scrollTo(options),
      scrollToEnd: (options?: { animated?: boolean }) => list.current?.scrollToEnd(options),
      flashScrollIndicators: () => list.current?.flashScrollIndicators(),
      getScrollResponder: () => list.current?.getScrollResponder(),
      measure: native?.measure?.bind(native),
      measureInWindow: native?.measureInWindow?.bind(native),
      recordInteraction: () => refresh(size.offset, size.content),
    };
  });
}

function useHistoryPosition(
  props: RowsFlatListProps,
  list: React.RefObject<HistoryScroll | null>,
  size: ListSize,
  rows: Map<string, React.ReactNode>,
  refresh: (y: number, content?: number) => boolean
) {
  const last = props.rowIds.at(-1);
  const hasTail = last !== undefined && rows.has(last);
  const [ready, setReady] = React.useState(false);
  const request = React.useRef(-1);
  const position = useNextFrame(() => {
    if (last === undefined || !size.viewport || !size.contentReady || !list.current) return;
    if (!ready && !hasTail) {
      refresh(size.content, size.content);
      return;
    }
    const req = props.scrollRequest;
    const pending = req && Number.isSafeInteger(req.id) && req.id > request.current;
    // AppKit follows layout changes at commit time. Only position on initial
    // mount or a new explicit request, never replay an old content size.
    if (ready && !pending) return;
    const target = ready && pending ? req.target : 'end';
    if (target !== 'end' && !Number.isFinite(target)) return;
    if (pending && typeof req.animated !== 'undefined' && typeof req.animated !== 'boolean') return;
    const y = target === 'end' ? Math.max(0, size.content - size.viewport) : Math.max(0, target);
    if (!refresh(y, target === 'end' ? size.content : undefined)) return;
    if (pending) request.current = req.id;
    size.offset = y;
    size.scrolledAway = target !== 'end';
    const animated = !!(ready && pending && req.animated);
    if (target === 'end') list.current.scrollToEnd({ animated });
    else list.current.scrollTo({ y, animated });
    if (!ready) {
      const result = props.onInitialScrollComplete?.({ x: 0, y });
      if (!Object.is(result, skippedRowCallback)) setReady(true);
    }
  });
  React.useLayoutEffect(() => {
    if (last === undefined) {
      size.contentReady = false;
      setReady(false);
      return;
    }
    if ((!ready && hasTail) || (props.scrollRequest && props.scrollRequest.id > request.current))
      position();
  });
  return { ready, position };
}

const HistoryRows = React.forwardRef<unknown, RowsFlatListProps>((props, ref) => {
  const rows = useGuestRows(props);
  const ids = props.rowIds;
  const measured = React.useRef(new Map<string, number>()).current;
  const layout = React.useMemo(() => historyLayout(ids, measured), [ids, measured]);
  const size = React.useRef({ ...unmeasured }).current;
  const list = React.useRef<HistoryScroll>(null);
  const refresh = useHistoryWindow(props, layout, size);
  useHistoryRef(ref, list, ids, layout, size, refresh);
  const { ready, position } = useHistoryPosition(props, list, size, rows, refresh);
  const hidden = !ready && ids.length > 0;
  const [width, setWidth] = React.useState(0);
  // Coalesce only history work. Forward scroll events immediately, and use the
  // offset and content height from the same sample for the next window.
  const requestWindow = useNextFrame(refresh);
  const events = historyEvents(props, size, ready, position, requestWindow, (next) => {
    if (width && next !== width) layout.clear();
    setWidth(next);
  });
  return (
    <ScrollView
      nativeID="keel-history"
      scrollEnabled={props.scrollEnabled}
      ref={list}
      testID={props.testID}
      style={hidden ? [props.style, { opacity: 0 }] : props.style}
      pointerEvents={hidden ? 'none' : undefined}
      scrollEventThrottle={16}
      contentContainerStyle={props.contentContainerStyle}
      keyboardShouldPersistTaps={props.keyboardShouldPersistTaps}
      {...{ actriumScrollToEndOnLayout: props.scrollToEndOnLayout === true }}
      maintainVisibleContentPosition={
        ready && props.scrollToEndOnLayout === false ? historyAnchor : undefined
      }
      {...events}
    >
      {historyCells(props, rows, layout)}
    </ScrollView>
  );
});

function historyEvents(
  props: RowsFlatListProps,
  size: ListSize,
  ready: boolean,
  position: () => void,
  refresh: (y: number, content?: number) => void,
  resize: (width: number) => void
) {
  function remeasure() {
    if (!ready) return position();
    const follow = props.scrollToEndOnLayout && !size.scrolledAway;
    const y = follow ? Math.max(0, size.content - size.viewport) : size.offset;
    refresh(y, follow ? size.content : undefined);
  }
  return {
    onLayout: (event: LayoutChangeEvent) => {
      const { width, height } = event.nativeEvent.layout;
      resize(width);
      size.viewport = height;
      props.onLayout?.({ nativeEvent: { layout: event.nativeEvent.layout } });
      remeasure();
    },
    onContentSizeChange: (width: number, height: number) => {
      const growing = height > size.content;
      size.content = height;
      size.contentReady = props.rowIds.length > 0;
      props.onContentSizeChange?.(width, height);
      // Do not replace a pending wheel request with the growing tail while
      // the Guest is still processing the change in following state.
      if (ready && growing && (size.scrolledAway || !props.scrollToEndOnLayout)) return;
      remeasure();
    },
    onScroll: (event: NativeSyntheticEvent<NativeScrollEvent>) => {
      if (!ready) return;
      const { contentOffset, contentSize } = event.nativeEvent;
      if (contentSize.height - size.viewport - contentOffset.y < followThreshold) {
        size.scrolledAway = false;
      } else if (contentOffset.y < size.offset) {
        size.scrolledAway = true;
      }
      size.offset = contentOffset.y;
      refresh(contentOffset.y, contentSize.height);
      props.onScroll?.(rowScrollEvent(event));
    },
  };
}

export const RowsFlatList = React.forwardRef<FlatList<unknown>, RowsFlatListProps>((props, ref) =>
  props.nativeEndFollowing && props.initialScrollPosition === 'end' ? (
    <HistoryRows ref={ref} {...props} />
  ) : (
    <VirtualRows ref={ref} {...props} />
  )
);
