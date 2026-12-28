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
  View,
} from 'react-native';
import type { LayoutEvent, ScrollEvent, ScrollRequest } from '../../../shared/style-types';
import { skippedRowCallback } from '../../receiver/row-callback';

import {
  alignedOffset,
  arrived,
  createJump,
  type JumpTarget,
  jumpRows,
  observeMovement,
  type RowJump,
  resolveJump,
  retainDestination,
  type ScrollAnimation,
  startAnimation,
} from './list-jump';
import { type Motion, recordLayout, trackMotion, useMotion } from './list-motion';
import { type HistoryLayout, historyWindow, rowWindow } from './list-window';
import {
  historyLayoutEvents,
  useContentWidth,
  useHistoryLayout,
  useHistoryWindow,
  useInitialPosition,
  useInitialRows,
  useMeasuredRows,
} from './use-row-window';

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
  /** Host handles scrolling with a single bounded window of Guest rows. */
  windowedRows?: boolean;
  /** Maximum number of already visible rows kept for a return gesture. */
  retainedRowLimit?: number;
  /** Bound speculative work while the directional reserve is active. */
  unmeasuredRowLimit?: number;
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
type ScrollPosition = { offset: number; content: number; viewport: number };
export type ListSize = ScrollPosition & {
  width: number;
  observed?: ScrollPosition;
  animation?: ScrollAnimation;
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
        windowSize={7}
        removeClippedSubviews={false}
        CellRendererComponent={RowCell}
        {...nativeFollow}
        {...scrollEvents(props, size, heights, scheduleLayout, position.hidden, list)}
      />
    </rowLayoutContext.Provider>
  );
});

type HistoryScroll = React.ComponentRef<typeof ScrollView> & {
  getNativeScrollRef?: () => React.ComponentRef<typeof View> | null;
};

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
        removeClippedSubviews={
          !props.windowedRows &&
          !props.nativeEndFollowing &&
          props.rowIds.length > (props.initialNumToRender ?? 12)
        }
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

type OffsetTarget = { offset: number; animated?: boolean };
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
  refresh: (y: number, content?: number) => void,
  navigate?: (target: JumpTarget, animated: boolean) => void
) {
  React.useImperativeHandle(ref, () => {
    const native = list.current?.getNativeScrollRef?.();
    const scrollToOffset = ({ offset, animated = true }: OffsetTarget) => {
      if (!Number.isFinite(offset)) return;
      if (navigate) return navigate(offset, animated);
      refresh(offset);
      list.current?.scrollTo({ y: offset, animated });
    };
    const scrollToIndex = (target: HistoryTarget) => {
      const { index, animated, viewPosition = 0, viewOffset = 0 } = target;
      if (!Number.isSafeInteger(index) || index < 0 || index >= ids.length) return;
      if (!Number.isFinite(viewPosition) || !Number.isFinite(viewOffset)) return;
      const alignment = { id: ids[index]!, viewPosition, viewOffset };
      if (navigate) return navigate(alignment, animated ?? true);
      scrollToOffset({ offset: alignedOffset(layout, index, size.viewport, alignment), animated });
    };
    return {
      scrollToOffset,
      scrollToIndex,
      scrollToItem: ({ item, ...options }: Omit<HistoryTarget, 'index'> & { item: string }) =>
        scrollToIndex({ ...options, index: ids.indexOf(item) }),
      scrollTo: (options: { x?: number; y?: number; animated?: boolean }) =>
        navigate && options.y !== undefined
          ? scrollToOffset({ offset: options.y, animated: options.animated })
          : list.current?.scrollTo(options),
      scrollToEnd: (options?: { animated?: boolean }) =>
        navigate ? navigate('end', options?.animated ?? true) : list.current?.scrollToEnd(options),
      flashScrollIndicators: () => list.current?.flashScrollIndicators(),
      getScrollResponder: () => list.current?.getScrollResponder(),
      measure: native?.measure?.bind(native),
      measureInWindow: native?.measureInWindow?.bind(native),
      recordInteraction: () => refresh(size.offset, size.content),
    };
  });
}

type ScrollHistory = (y: number, command: { end: boolean; animated: boolean }) => boolean;

function useHistoryScroller(
  list: React.RefObject<HistoryScroll | null>,
  size: ListSize,
  props: RowsFlatListProps,
  rows: Map<string, React.ReactNode>,
  layout: HistoryLayout
) {
  const { phase, complete, ready } = useInitialPosition(props, size);
  const shown = useInitialRows(props, rows, ready, layout, size.viewport);
  const openingAtEnd = !ready && props.initialScrollPosition === 'end';
  const edge = props.rowIds.at(openingAtEnd ? -1 : 0);
  // RCTScrollView on iOS infers a horizontal end when a child overflows the width.
  const useNativeEnd = props.nativeEndFollowing || Platform.OS === 'android';
  const scroll: ScrollHistory = (y, { end, animated }) => {
    if (!list.current) return false;
    size.offset = y;
    size.scrolledAway = size.content - size.viewport - y >= followThreshold;
    if (end && useNativeEnd) list.current.scrollToEnd({ animated });
    else list.current.scrollTo({ y, animated });
    return complete(y);
  };
  function position(req: ScrollRequest | undefined, refresh: ReturnType<typeof useHistoryWindow>) {
    const target = openingAtEnd ? 'end' : (req?.target ?? 0);
    const offset =
      target === 'end' ? Math.max(0, size.content - size.viewport) : Math.max(0, target);
    if (!refresh(offset, target === 'end' ? size.content : undefined)) return false;
    if (!ready && (edge === undefined || !shown.has(edge))) return false;
    return scroll(offset, { end: target === 'end', animated: !openingAtEnd && !!req?.animated });
  }
  return { ready, shown, openingAtEnd, scroll, position, phase, complete };
}

function useRowJump(
  props: RowsFlatListProps,
  layout: HistoryLayout,
  size: ListSize,
  mounted: Set<string>,
  scroll: ScrollHistory,
  refresh: ReturnType<typeof useHistoryWindow>,
  pending: React.RefObject<RowJump | undefined>
) {
  const requested = React.useRef<string[]>([]);
  function cancel() {
    if (!pending.current && !size.animation) return;
    pending.current = undefined;
    size.animation = undefined;
    refresh(size.offset, size.content, true);
  }
  function advance(commit: boolean) {
    const jump = pending.current;
    if (!jump) return;
    const destination = resolveJump(jump, layout, size, mounted);
    if (!destination) return cancel();
    if (destination.ready) {
      if (!commit) return;
      const from = size.offset;
      if (!scroll(destination.y, destination)) return;
      pending.current = undefined;
      startAnimation(layout, size, from, destination);
      refresh(size.offset, undefined, true);
      return;
    }
    const window = rowWindow(layout.ids, layout, destination.top, size.viewport, 0);
    const next = jumpRows(jump, layout, window.rows);
    const last = requested.current;
    if (next.length === last.length && next.every((id, i) => id === last[i])) return;
    if (!Object.is(props.onRenderRows(next), skippedRowCallback)) requested.current = next;
  }
  function begin(target: JumpTarget, animated: boolean) {
    size.animation = undefined;
    requested.current = [];
    pending.current = createJump(layout, size, target, animated);
  }
  return { begin, advance, cancel };
}

function shouldFollow(props: RowsFlatListProps, size: ListSize, y: number) {
  return (
    !size.animation &&
    !props.nativeEndFollowing &&
    props.scrollToEndOnLayout &&
    !size.scrolledAway &&
    size.contentReady &&
    y === Math.max(0, size.content - size.viewport) &&
    y !== size.offset
  );
}

function pendingRequest(req: ScrollRequest | undefined, last: number) {
  if (!req || !Number.isSafeInteger(req.id) || req.id <= last) return;
  if (req.target !== 'end' && !Number.isFinite(req.target)) return;
  if (req.animated !== undefined && typeof req.animated !== 'boolean') return;
  return req;
}

function useWindowNavigation(
  props: RowsFlatListProps,
  layout: HistoryLayout,
  size: ListSize,
  scroller: ReturnType<typeof useHistoryScroller>,
  refresh: ReturnType<typeof useHistoryWindow>,
  pending: React.RefObject<RowJump | undefined>,
  last: React.RefObject<number>
) {
  const { ready, shown, scroll, openingAtEnd } = scroller;
  const mounted = useMeasuredRows(shown);
  const jump = useRowJump(props, layout, size, mounted, scroll, refresh, pending);

  // A layout event and a jump can arrive in either order. Only one operation
  // chooses the Guest window each frame, using the latest committed rows.
  const schedule = useNextFrame((y?: number, content?: number) => {
    if (scroller.phase.current === 'dragging' || !size.viewport || !size.contentReady) return;
    const req = pendingRequest(props.scrollRequest, last.current);
    if (req && props.windowedRows && !openingAtEnd) {
      last.current = req.id;
      jump.begin(req.target, req.animated ?? false);
    }
    if (pending.current) return jump.advance(true);
    if (scroller.phase.current !== 'ready' || req) {
      if (scroller.position(req, refresh) && req) last.current = req.id;
      return;
    }
    if (y === undefined) return;
    if (shouldFollow(props, size, y)) scroll(y, { end: true, animated: false });
    refresh(y, content);
  });
  function navigate(target: JumpTarget, animated: boolean) {
    if (!layout.ids.length || !size.viewport) return;
    jump.begin(target, animated);
    jump.advance(false);
    schedule();
  }
  function interrupt() {
    const req = pendingRequest(props.scrollRequest, last.current);
    if (req) last.current = req.id;
    jump.cancel();
  }
  React.useLayoutEffect(() => {
    const queued = !ready || pending.current || pendingRequest(props.scrollRequest, last.current);
    if (!layout.ids.length) pending.current = undefined;
    else if (size.contentReady && queued) schedule();
  });
  return { navigate, interrupt, schedule, mounted };
}

function useWindowController(
  props: RowsFlatListProps,
  ref: React.ForwardedRef<unknown>,
  rows: Map<string, React.ReactNode>
) {
  const ids = props.rowIds;
  const layout = useHistoryLayout(props);
  const size = React.useRef({ ...unmeasured }).current;
  const list = React.useRef<HistoryScroll>(null);
  const motion = useMotion();
  const scroller = useHistoryScroller(list, size, props, rows, layout);
  const { ready, shown } = scroller;
  const pending = React.useRef<RowJump | undefined>(undefined);
  const last = React.useRef(-1);
  // Reserve the window during the commit, before the first row request can evict the reader.
  const queued =
    !!props.windowedRows &&
    !scroller.openingAtEnd &&
    !!pendingRequest(props.scrollRequest, last.current);
  const refresh = useHistoryWindow(props, layout, size, motion, pending, queued);
  const jump = useWindowNavigation(props, layout, size, scroller, refresh, pending, last);
  const navigate = props.windowedRows ? jump.navigate : undefined;
  useHistoryRef(ref, list, ids, layout, size, refresh, navigate);
  const hidden = !ready && ids.length > 0 && props.initialScrollPosition === 'end';
  const resize = useContentWidth(layout, jump.mounted);
  const events = historyEvents(props, size, motion, scroller, jump, resize);
  const onRowLayout: RowLayoutHandler = (id, row) => {
    jump.mounted.add(id);
    if (pending.current) jump.schedule();
    recordLayout(motion, id);
    props.onRowLayout?.(id, row);
  };
  return { list, layout, hidden, ready, events, onRowLayout, shown };
}

const WindowedRows = React.forwardRef<unknown, RowsFlatListProps>((props, ref) => {
  const rows = useGuestRows(props);
  const { list, layout, hidden, ready, events, onRowLayout, shown } = useWindowController(
    props,
    ref,
    rows
  );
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
      {...(props.nativeEndFollowing && {
        actriumScrollToEndOnLayout: props.scrollToEndOnLayout === true,
      })}
      maintainVisibleContentPosition={
        ready && !props.scrollToEndOnLayout ? historyAnchor : undefined
      }
      {...events}
    >
      {historyCells({ ...props, onRowLayout }, shown, layout)}
    </ScrollView>
  );
});

function dragEvents(
  size: ListSize,
  { phase, complete }: ReturnType<typeof useHistoryScroller>,
  { schedule: refresh, interrupt }: ReturnType<typeof useWindowNavigation>
) {
  return {
    onScrollBeginDrag: () => {
      if (phase.current !== 'ready') phase.current = 'dragging';
      interrupt();
    },
    onScrollEndDrag: (event: NativeSyntheticEvent<NativeScrollEvent>) => {
      if (phase.current !== 'dragging') return;
      const { contentOffset, contentSize } = event.nativeEvent;
      size.offset = contentOffset.y;
      size.scrolledAway = contentSize.height - size.viewport - size.offset >= followThreshold;
      if (complete(size.offset)) refresh(size.offset, contentSize.height);
    },
    onMomentumScrollEnd: (event: NativeSyntheticEvent<NativeScrollEvent>) => {
      if (!arrived(size, event.nativeEvent)) return;
      size.animation = undefined;
      size.offset = event.nativeEvent.contentOffset.y;
      refresh(size.offset, event.nativeEvent.contentSize.height);
    },
  };
}

function historyEvents(
  props: RowsFlatListProps,
  size: ListSize,
  motion: Motion,
  scroller: ReturnType<typeof useHistoryScroller>,
  navigation: ReturnType<typeof useWindowNavigation>,
  resize: (width: number) => void
) {
  const { phase, complete, openingAtEnd } = scroller;
  const { schedule: refresh, interrupt } = navigation;
  function remeasure(growing = false) {
    if (phase.current !== 'ready') return refresh();
    const follow = !size.animation && props.scrollToEndOnLayout && !size.scrolledAway;
    // Do not replace a pending wheel request with the growing tail while
    // the Guest is still processing the change in following state.
    if (growing && !follow) return;
    const y = follow ? Math.max(0, size.content - size.viewport) : size.offset;
    refresh(y, follow ? size.content : undefined);
  }
  return {
    ...historyLayoutEvents(props, size, remeasure, resize),
    ...dragEvents(size, scroller, navigation),
    onScroll: (event: NativeSyntheticEvent<NativeScrollEvent>) => {
      const { contentOffset, contentSize } = event.nativeEvent;
      if (phase.current !== 'ready') {
        const wheel = props.nativeEndFollowing && !openingAtEnd && contentOffset.y !== size.offset;
        if (phase.current !== 'dragging' && !wheel) return;
        interrupt();
        size.scrolledAway = contentSize.height - size.viewport - contentOffset.y >= followThreshold;
        if (!complete(contentOffset.y)) return;
      }
      if (contentSize.height - size.viewport - contentOffset.y < followThreshold) {
        size.scrolledAway = false;
      } else if (contentOffset.y < size.offset) {
        size.scrolledAway = true;
      }
      const movement = observeMovement(size, event.nativeEvent);
      trackMotion(motion, size, contentOffset.y, refresh);
      size.offset = contentOffset.y;
      if (props.nativeEndFollowing && movement.moved) interrupt();
      refresh(contentOffset.y, contentSize.height);
      props.onScroll?.(rowScrollEvent(event));
    },
  };
}

// RNW has neither AppKit's native tail following nor its reading anchor.
// Keep both in layout coordinates so reflow above the reader can be compensated.
type ReadingAnchor = { id: string; index: number; inset: number };
type WindowsPosition = {
  anchor?: ReadingAnchor;
  jump?: RowJump;
  request: number;
  previous?: string[];
  ahead: number;
  lastScroll: number;
  idle?: ReturnType<typeof setTimeout>;
};

function readingAnchor(ids: readonly string[], layout: HistoryLayout, top: number): ReadingAnchor {
  const index = layout.indexAt(top);
  return { id: ids[index]!, index, inset: top - layout.offset(index) };
}

function anchoredTop(anchor: ReadingAnchor, layout: HistoryLayout) {
  const index =
    layout.positions.get(anchor.id) ?? Math.min(anchor.index, layout.positions.size - 1);
  const start = layout.offset(index);
  return start + Math.min(anchor.inset, Math.max(0, layout.offset(index + 1) - start - 1));
}

// Grow the reserve in batches as layout arrives. Otherwise a tall window
// can request many large documents at once based on estimated heights.
const windowsReserve = { screens: 4, maxRows: 32, batchSize: 4 };

function useWindowsRange(
  props: RowsFlatListProps,
  layout: HistoryLayout,
  position: WindowsPosition,
  size: ListSize,
  rows: Map<string, React.ReactNode>
) {
  const { rowIds: ids, onRenderRows } = props;
  // Limit the first commit even when a Guest has already sent a full batch.
  const [window, setWindow] = React.useState(() =>
    ids.slice(-Math.max(1, Math.min(4, props.initialNumToRender ?? 4)))
  );
  const request = (top: number, height: number, ready: boolean) => {
    // Keep initial rendering small. Once visible, RNW can cross four screens
    // before the next Guest commit, including the first wheel event after idle.
    const rows = ready
      ? rowWindow(ids, layout, top, height, position.ahead, undefined, windowsReserve).rows
      : historyWindow(ids, layout, top, height).rows;
    const next = position.jump
      ? jumpRows(position.jump, layout, rows)
      : retainDestination(size, layout, rows);
    const previous = position.previous;
    if (previous?.length === next.length && next.every((id, i) => previous[i] === id)) return true;
    if (Object.is(onRenderRows(next), skippedRowCallback)) return false;
    position.previous = next;
    setWindow(next);
    return true;
  };
  // Keep the last committed cells until a distant request reaches the Guest.
  // Only retain IDs, never children that disappeared from the current snapshot.
  const committed = React.useRef(window);
  const visible = window.some((id) => rows.has(id)) ? window : committed.current;
  React.useLayoutEffect(() => {
    committed.current = visible;
  }, [visible]);
  const shown = new Map<string, React.ReactNode>();
  for (const id of visible) if (rows.has(id)) shown.set(id, rows.get(id));
  // Some Guests keep sending a live reply while the reader is elsewhere.
  // Keep its measured height current without requesting any extra rows.
  const tail = ids.at(-1);
  if (tail !== undefined && rows.has(tail)) shown.set(tail, rows.get(tail));
  const mounted = useMeasuredRows(shown);
  return { shown, request, mounted };
}

function useWindowsPosition(
  props: RowsFlatListProps,
  list: React.RefObject<HistoryScroll | null>,
  layout: HistoryLayout,
  size: ListSize,
  state: WindowsPosition,
  range: ReturnType<typeof useWindowsRange>
) {
  const ids = props.rowIds;
  const [ready, setReady] = React.useState(false);
  const refresh = useNextFrame(() => {
    if (!ids.length || !size.viewport || !list.current) return;
    if (size.animation) return void range.request(size.offset, size.viewport, ready);
    const destination = state.jump && resolveJump(state.jump, layout, size, range.mounted);
    if (state.jump && !destination) state.jump = undefined;
    const follow =
      !ready || (destination?.end ?? (props.scrollToEndOnLayout && !size.scrolledAway));
    const end = Math.max(0, size.content - size.viewport);
    const top =
      destination?.top ??
      (follow
        ? layout.end(size.viewport)
        : state.anchor
          ? anchoredTop(state.anchor, layout)
          : size.offset);
    if (!range.request(top, size.viewport, ready) || !size.contentReady) return;
    const target = follow ? ids.at(-1)! : ids[layout.indexAt(top)]!;
    if (destination ? !destination.ready : !range.shown.has(target)) return;
    const y = destination?.y ?? (follow ? end : Math.max(0, Math.min(end, top)));
    const animated = destination?.animated ?? false;
    if (follow && (!ready || destination || Math.abs(size.offset - end) >= 0.5)) {
      list.current.scrollToEnd({ animated });
    } else if (!follow && (destination || Math.abs(size.offset - y) >= 1)) {
      list.current.scrollTo({ y, animated });
    }
    const from = size.offset;
    size.offset = y;
    if (destination) startAnimation(layout, size, from, destination);
    state.jump = undefined;
    state.anchor = follow ? undefined : readingAnchor(ids, layout, top);
    if (!ready) {
      const result = props.onInitialScrollComplete?.({ x: 0, y });
      if (!Object.is(result, skippedRowCallback)) setReady(true);
    }
  });
  return { ready, setReady, refresh };
}

function useWindowsNavigation(
  props: RowsFlatListProps,
  layout: HistoryLayout,
  size: ListSize,
  state: WindowsPosition,
  { ready, setReady, refresh }: ReturnType<typeof useWindowsPosition>
) {
  const ids = props.rowIds;
  const navigate = (target: JumpTarget, animated: boolean) => {
    if (!ids.length || !size.viewport) return;
    // A numeric tail can grow offscreen. An indexed jump always keeps its row identity.
    const end = size.content - size.viewport;
    const atEnd =
      target === 'end' || (typeof target === 'number' && end > 0 && target >= end - 0.5);
    size.animation = undefined;
    state.jump = createJump(layout, size, atEnd ? 'end' : target, animated);
    state.ahead = 0;
    size.scrolledAway = !atEnd;
    refresh();
  };
  // A streaming render with the same setting must preserve a pending wheel scroll.
  React.useLayoutEffect(() => {
    if (props.scrollToEndOnLayout) size.scrolledAway = false;
  }, [props.scrollToEndOnLayout, size]);
  React.useLayoutEffect(() => {
    if (!ids.length) {
      state.previous = undefined;
      state.anchor = undefined;
      state.jump = undefined;
      size.observed = undefined;
      size.animation = undefined;
      size.contentReady = false;
      size.scrolledAway = false;
      setReady(false);
      return;
    }
    const req = pendingRequest(props.scrollRequest, state.request);
    if (req) {
      state.request = req.id;
      if (ready) navigate(req.target, req.animated ?? false);
    }
    refresh();
  });
  return navigate;
}

function windowsScroll(
  props: RowsFlatListProps,
  layout: HistoryLayout,
  size: ListSize,
  state: WindowsPosition,
  { ready, refresh }: ReturnType<typeof useWindowsPosition>
) {
  return (event: NativeSyntheticEvent<NativeScrollEvent>) => {
    if (!ready || !props.rowIds.length) return;
    const { contentOffset, contentSize, layoutMeasurement } = event.nativeEvent;
    const y = contentOffset.y;
    const { delta, moved } = observeMovement(size, event.nativeEvent);
    const now = Date.now();
    // Add up to 2.5 viewports in the direction of travel, subject to the row cap.
    const velocity = delta / Math.max(16, now - state.lastScroll);
    state.ahead = Math.sign(delta) * Math.min(size.viewport * 2.5, Math.abs(velocity) * 160);
    state.lastScroll = now;
    clearTimeout(state.idle);
    state.idle = setTimeout(() => {
      state.ahead = 0;
      refresh();
    }, 200);
    const gap = contentSize.height - layoutMeasurement.height - y;
    // Even the first few points of upward motion must stop a queued follow.
    // Otherwise scrollToEnd cancels the animation inside the follow threshold.
    if (gap <= 0.5 || (delta > 0 && gap < followThreshold)) size.scrolledAway = false;
    else if (delta < -0.5) {
      size.scrolledAway = true;
    }
    if (moved) state.jump = undefined;
    if (!state.jump) state.anchor = readingAnchor(props.rowIds, layout, y);
    size.offset = y;
    refresh();
    props.onScroll?.(rowScrollEvent(event));
  };
}

function windowsDragEvents(
  state: WindowsPosition,
  layout: HistoryLayout,
  size: ListSize,
  refresh: () => void
) {
  function stop(y: number) {
    state.jump = undefined;
    size.animation = undefined;
    size.offset = y;
    size.scrolledAway = size.content - size.viewport - y >= followThreshold;
    state.anchor = readingAnchor(layout.ids, layout, y);
    refresh();
  }
  return {
    onScrollBeginDrag() {
      if (state.jump || size.animation) stop(size.offset);
    },
    onMomentumScrollEnd(event: NativeSyntheticEvent<NativeScrollEvent>) {
      if (arrived(size, event.nativeEvent)) stop(event.nativeEvent.contentOffset.y);
    },
  };
}

const WindowsHistoryRows = React.forwardRef<unknown, RowsFlatListProps>((props, ref) => {
  const ids = props.rowIds;
  const rows = useGuestRows(props);
  const layout = useHistoryLayout(props);
  const list = React.useRef<HistoryScroll>(null);
  const size = React.useRef({ ...unmeasured }).current;
  const state = React.useRef<WindowsPosition>({ request: -1, ahead: 0, lastScroll: 0 }).current;
  const range = useWindowsRange(props, layout, state, size, rows);
  const position = useWindowsPosition(props, list, layout, size, state, range);
  const navigate = useWindowsNavigation(props, layout, size, state, position);
  useHistoryRef(ref, list, ids, layout, size, position.refresh, navigate);
  React.useEffect(() => () => clearTimeout(state.idle), [state]);

  const resize = useContentWidth(layout, range.mounted);
  const events = historyLayoutEvents(props, size, position.refresh, resize);
  const onRowLayout: RowLayoutHandler = (id, row) => {
    range.mounted.add(id);
    props.onRowLayout?.(id, row);
    position.refresh();
  };
  const hidden = !position.ready && ids.length > 0;
  return (
    <ScrollView
      nativeID="keel-history"
      ref={list}
      scrollEnabled={props.scrollEnabled}
      testID={props.testID}
      style={hidden ? [props.style, { opacity: 0 }] : props.style}
      pointerEvents={hidden ? 'none' : undefined}
      scrollEventThrottle={16}
      contentContainerStyle={props.contentContainerStyle}
      keyboardShouldPersistTaps={props.keyboardShouldPersistTaps}
      {...events}
      {...windowsDragEvents(state, layout, size, position.refresh)}
      onScroll={windowsScroll(props, layout, size, state, position)}
    >
      {historyCells({ ...props, onRowLayout }, range.shown, layout)}
    </ScrollView>
  );
});

export const RowsFlatList = React.forwardRef<FlatList<unknown>, RowsFlatListProps>((props, ref) =>
  props.windowedRows || (props.nativeEndFollowing && props.initialScrollPosition === 'end') ? (
    <WindowedRows ref={ref} {...props} />
  ) : Platform.OS === 'windows' && props.initialScrollPosition === 'end' ? (
    <WindowsHistoryRows ref={ref} {...props} />
  ) : (
    <VirtualRows ref={ref} {...props} />
  )
);
