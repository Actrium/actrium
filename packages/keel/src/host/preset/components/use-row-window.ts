import React from 'react';
import { type LayoutChangeEvent, StyleSheet } from 'react-native';
import { skippedRowCallback } from '../../receiver/row-callback';
import type { ListSize, RowsFlatListProps } from './flat-list-rows';
import { type RowJump, retainDestination } from './list-jump';
import type { Motion } from './list-motion';
import {
  type HistoryLayout,
  type HistoryWindow,
  historyLayout,
  rememberVisibleRows,
  rowWindow,
} from './list-window';

export function useHistoryLayout({ rowIds, contentContainerStyle }: RowsFlatListProps) {
  const measured = React.useRef(new Map<string, number>()).current;
  const style = StyleSheet.flatten(contentContainerStyle);
  const vertical = style?.paddingVertical ?? style?.padding;
  const top = style?.paddingTop ?? vertical;
  const bottom = style?.paddingBottom ?? vertical;
  const layout = React.useMemo(
    () =>
      historyLayout(
        rowIds,
        measured,
        typeof top === 'number' ? top : 0,
        typeof bottom === 'number' ? bottom : 0
      ),
    [rowIds, measured, top, bottom]
  );
  React.useLayoutEffect(() => {
    for (const id of measured.keys()) if (!layout.positions.has(id)) measured.delete(id);
  }, [layout, measured]);
  return layout;
}

// Cached heights size spacers across evictions. Only layouts from the current
// mount can confirm that a destination is ready for a native scroll command.
export function useMeasuredRows(shown: ReadonlyMap<string, React.ReactNode>) {
  const measured = React.useRef(new Set<string>()).current;
  React.useLayoutEffect(() => {
    for (const id of measured) if (!shown.has(id)) measured.delete(id);
  }, [measured, shown]);
  return measured;
}

// Width belongs to the content, which may stay fixed as the outer viewport resizes.
// Mounted cells report changes through onLayout and can keep their last known size.
export function useContentWidth(layout: HistoryLayout, mounted: ReadonlySet<string>) {
  const [width, setWidth] = React.useState(0);
  return (next: number) => {
    if (next <= 0 || next === width) return;
    if (width) layout.invalidateOffscreen(mounted);
    // The first measurement also lets the staged tail fill the viewport before positioning.
    setWidth(next);
  };
}

// Coalesced scroll samples must not overwrite a layout-driven follow request.
// Revalidate ownership and read the newest dimensions at the frame boundary.
export function consumeFollow(props: RowsFlatListProps, size: ListSize) {
  if (!size.recheckEnd) return;
  size.recheckEnd = false;
  if (size.animation || size.scrolledAway || !props.scrollToEndOnLayout) return;
  return Math.max(0, size.content - size.viewport);
}

export function historyLayoutEvents(
  props: RowsFlatListProps,
  size: ListSize,
  remeasure: (growing?: boolean) => void,
  resize: (width: number) => void
) {
  return {
    onLayout: (event: LayoutChangeEvent) => {
      size.viewport = event.nativeEvent.layout.height;
      props.onLayout?.({ nativeEvent: { layout: event.nativeEvent.layout } });
      remeasure();
    },
    onContentSizeChange: (width: number, height: number) => {
      resize(width);
      const growing = height > size.content;
      size.content = height;
      size.contentReady = props.rowIds.length > 0;
      props.onContentSizeChange?.(width, height);
      remeasure(growing);
    },
  };
}

function requestHistoryRows(window: HistoryWindow, send: RowsFlatListProps['onRenderRows']) {
  window.pending = Object.is(send(window.rows), skippedRowCallback);
  return !window.pending;
}

function useHistoryRange(
  props: RowsFlatListProps,
  layout: HistoryLayout,
  size: ListSize,
  jump: React.RefObject<RowJump | undefined>,
  queued: boolean
) {
  const { rowIds: ids, onRenderRows, scrollToEndOnLayout } = props;
  const previous = React.useRef<HistoryWindow | undefined>(undefined);
  React.useLayoutEffect(() => {
    if (scrollToEndOnLayout) size.scrolledAway = false;
  }, [scrollToEndOnLayout, size]);
  // A short list can grow without moving the native scroll offset. Keep the
  // reading position or its distance to the tail, even before the next layout.
  React.useLayoutEffect(() => {
    const current = previous.current;
    if (!current) return;
    if (!ids.length) {
      previous.current = undefined;
      return;
    }
    // The jump owns the Guest request until it completes or is cancelled.
    if (queued || jump.current) return;
    const { first, index, count, rows } = current;
    if (count === ids.length && rows.every((id, i) => ids[first + i] === id)) {
      if (current.pending) requestHistoryRows(current, onRenderRows);
      return;
    }
    const anchor = layout.positions.get(rows[index - first]!) ?? Math.min(ids.length - 1, index);
    // Native anchoring adjusts the offset before the next scroll event. Keep
    // the same offset inside the anchor if a content-size event arrives first.
    const following = !size.animation && scrollToEndOnLayout && !size.scrolledAway;
    const top = following ? layout.end(size.viewport) : layout.offset(anchor) + current.inset;
    // The predicted tail selects rows. Only a native event or command moves the reader there.
    if (!following) size.offset = Math.max(0, top);
    previous.current = rowWindow(ids, layout, top, size.viewport, 0);
    const replacement = previous.current.rows;
    if (
      current.pending ||
      rows.length !== replacement.length ||
      rows.some((id, i) => replacement[i] !== id)
    )
      requestHistoryRows(previous.current, onRenderRows);
  }, [ids, layout, onRenderRows, scrollToEndOnLayout, size, jump, queued]);
  return previous;
}

function requestWindow(
  next: HistoryWindow,
  props: RowsFlatListProps,
  recent: Set<string>,
  layout: HistoryLayout,
  motion: Motion
) {
  const rendered = new Set(props.renderedRowIds);
  const missing = next.rows.filter((id) => !rendered.has(id));
  if (missing.length) {
    motion.requestedAt = Date.now();
    motion.requested = missing;
  }
  if (!recent.size) return requestHistoryRows(next, props.onRenderRows);
  const keep = [...recent].filter(
    (id) => layout.positions.has(id) && rendered.has(id) && !next.rows.includes(id)
  );
  return requestHistoryRows(next, (rows) => props.onRenderRows([...rows, ...keep]));
}

export function useHistoryWindow(
  input: RowsFlatListProps,
  layout: HistoryLayout,
  size: ListSize,
  motion: Motion,
  jump: React.RefObject<RowJump | undefined>,
  queued: boolean
) {
  const { onRenderRows, rowIds: ids, unmeasuredRowLimit } = input;
  const send = React.useCallback(
    (rows: string[]) => onRenderRows(retainDestination(size, layout, rows)),
    [onRenderRows, size, layout]
  );
  const props = { ...input, onRenderRows: send };
  const previous = useHistoryRange(props, layout, size, jump, queued);
  const recent = React.useRef(new Set<string>()).current;
  return (y: number, content?: number, force = false) => {
    if (jump.current || !ids.length || !size.viewport) return false;
    // The offset and content size come from the same native event. Measuring
    // from the tail tolerates a pending layout change above the viewport.
    const top = content === undefined ? y : layout.height() - (content - y);
    const next = rowWindow(ids, layout, top, size.viewport, motion.reserve, unmeasuredRowLimit);
    const current = previous.current;
    if (force || !current || !props.retainedRowLimit) recent.clear();
    else if (motion.departing) {
      const { renderedRowIds, retainedRowLimit } = props;
      rememberVisibleRows(recent, current, layout, size.viewport, renderedRowIds, retainedRowLimit);
    }
    motion.departing = false;
    if (
      !force &&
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
    return requestWindow(next, props, recent, layout, motion);
  };
}

// Taking a native position and delivering it to the Guest are independent.
// A retired Receiver can reject delivery, but it cannot keep a drag active.
export function useInitialPosition(props: RowsFlatListProps, size: ListSize) {
  const phase = React.useRef<'waiting' | 'dragging' | 'ready'>('waiting');
  const notification = React.useRef<number | undefined>(undefined);
  const [, redraw] = React.useReducer((n: number) => n + 1, 0);
  const empty = !props.rowIds.length;

  function deliver() {
    const y = notification.current;
    if (y === undefined) return;
    const result = props.onInitialScrollComplete?.({ x: 0, y });
    if (!Object.is(result, skippedRowCallback)) notification.current = undefined;
  }
  React.useLayoutEffect(() => {
    if (!empty) return deliver();
    phase.current = 'waiting';
    notification.current = undefined;
    size.contentReady = false;
    size.observed = undefined;
    size.animation = undefined;
    size.handoff = undefined;
    size.recheckEnd = false;
  });

  function complete(y: number) {
    if (phase.current === 'ready') return;
    phase.current = 'ready';
    notification.current = y;
    deliver();
    redraw();
  }
  function record(y: number) {
    if (notification.current !== undefined) notification.current = y;
  }
  return { phase, complete, record, ready: !empty && phase.current === 'ready' };
}

// Start with the last pair before layout. Once the viewport is known, mount
// its available rows on first paint and defer only the offscreen reserve.
export function useInitialRows(
  props: RowsFlatListProps,
  rows: Map<string, React.ReactNode>,
  ready: boolean,
  layout: HistoryLayout,
  viewport: number
) {
  const [expanded, expand] = React.useState(
    props.initialScrollPosition !== 'end' || rows.size <= 2
  );
  React.useEffect(() => {
    if (!ready || expanded) return;
    const frame = requestAnimationFrame(() => expand(true));
    return () => cancelAnimationFrame(frame);
  }, [ready, expanded]);
  if (expanded) return rows;
  const first = Math.min(layout.ids.length - 2, layout.indexAt(layout.end(viewport)));
  return new Map(
    layout.ids
      .slice(Math.max(0, first))
      .filter((id) => rows.has(id))
      .map((id) => [id, rows.get(id)])
  );
}
