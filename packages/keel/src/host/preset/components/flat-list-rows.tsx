import React from 'react';
import {
  FlatList,
  type FlatListProps,
  type LayoutChangeEvent,
  type ListRenderItem,
  type NativeScrollEvent,
  type NativeSyntheticEvent,
  View,
} from 'react-native';
import type { LayoutEvent, ScrollEvent, ScrollRequest } from '../../../shared/style-types';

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
  const previous = React.useRef<string[]>([]);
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
      if (
        ids.length === previous.current.length &&
        ids.every((id, i) => id === previous.current[i])
      )
        return;
      previous.current = ids;
      onRenderRows(ids);
    };
    if (history && mounted.current.size) schedule();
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

function useNextFrame(callback: () => void) {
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
  return React.useCallback(() => {
    if (frame.current !== undefined) return;
    frame.current = requestAnimationFrame(() => {
      frame.current = undefined;
      latest.current();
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
      size.current.offset = offset;
      setPosition({ ...position, hidden: false });
      props.onInitialScrollComplete?.({ x: 0, y: offset });
    }
  });

  React.useLayoutEffect(() => {
    if (position.hidden && readyForEnd) schedule();
  }, [position.hidden, readyForEnd, schedule]);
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

export const RowsFlatList = React.forwardRef<FlatList<unknown>, RowsFlatListProps>((props, ref) => {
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
