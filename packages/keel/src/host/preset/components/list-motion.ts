import React from 'react';
import type { NativeScrollEvent, NativeSyntheticEvent } from 'react-native';
import type { ScrollEvent } from '../../../shared/style-types';
import type { ListSize, RowsFlatListProps } from './flat-list-rows';
import { arrived, observeMovement, previousSample } from './list-jump';
import { scrollReserve } from './list-window';
import { historyLayoutEvents, type useInitialPosition } from './use-row-window';

export type Motion = {
  reserve: number;
  departing?: boolean;
  latency: number;
  lastTime?: number;
  lastY?: number;
  idle?: ReturnType<typeof setTimeout>;
  requestedAt?: number;
  requested?: string[];
};

export function useMotion() {
  const motion = React.useRef<Motion>({ reserve: 0, latency: 160 }).current;
  React.useEffect(() => () => clearTimeout(motion.idle), [motion]);
  return motion;
}

export function recordLayout(motion: Motion, id: string) {
  if (motion.requestedAt === undefined || !motion.requested?.includes(id)) return;
  const elapsed = Math.min(400, Math.max(32, Date.now() - motion.requestedAt));
  motion.latency = 0.75 * motion.latency + 0.25 * elapsed;
  motion.requestedAt = undefined;
  motion.requested = undefined;
}

export function trackMotion(
  motion: Motion,
  size: { viewport: number; offset: number; content: number },
  y: number,
  refresh: (y: number, content?: number) => void
) {
  const now = Date.now();
  const delta = y - (motion.lastY ?? size.offset);
  const elapsed = now - (motion.lastTime ?? now);
  motion.lastTime = now;
  motion.lastY = y;
  if (!delta) return;
  // A reader can pause and reverse before the directional reserve expires.
  if (motion.idle === undefined || elapsed >= 80) motion.departing = true;
  const reserve = scrollReserve(delta, elapsed, size.viewport, motion.latency);
  if (
    Math.sign(delta) !== Math.sign(motion.reserve) ||
    Math.abs(reserve) > Math.abs(motion.reserve)
  ) {
    motion.reserve = reserve;
  }
  clearTimeout(motion.idle);
  motion.idle = setTimeout(() => {
    motion.idle = undefined;
    motion.lastTime = undefined;
    motion.lastY = undefined;
    if (!motion.reserve) return;
    motion.reserve = 0;
    refresh(size.offset, size.content);
  }, 240);
}

export const followThreshold = 40;

type Scroller = ReturnType<typeof useInitialPosition> & { openingAtEnd: boolean };
type Navigation = {
  schedule: (offset?: number, content?: number) => void;
  interrupt: () => void;
};

export function rowScrollEvent({
  nativeEvent,
}: NativeSyntheticEvent<NativeScrollEvent>): ScrollEvent {
  const { contentOffset, contentSize, layoutMeasurement } = nativeEvent;
  return { nativeEvent: { contentOffset, contentSize, layoutMeasurement } };
}

function dragEvents(
  size: ListSize,
  { phase, complete, record }: Scroller,
  { schedule: refresh, interrupt }: Navigation,
  remeasure: () => void
) {
  return {
    onScrollBeginDrag: () => {
      if (phase.current !== 'ready') phase.current = 'dragging';
      interrupt();
    },
    onScrollEndDrag: (event: NativeSyntheticEvent<NativeScrollEvent>) => {
      const { contentOffset, contentSize } = event.nativeEvent;
      record(contentOffset.y);
      if (phase.current !== 'dragging') return;
      size.offset = contentOffset.y;
      size.scrolledAway = contentSize.height - size.viewport - size.offset >= followThreshold;
      complete(size.offset);
      refresh(size.offset, contentSize.height);
    },
    onMomentumScrollEnd: (event: NativeSyntheticEvent<NativeScrollEvent>) => {
      if (!arrived(size, event.nativeEvent)) return;
      const { reachedEnd } = observeMovement(size, event.nativeEvent);
      size.offset = event.nativeEvent.contentOffset.y;
      if (reachedEnd) size.scrolledAway = false;
      remeasure();
    },
  };
}

export function historyEvents(
  props: RowsFlatListProps,
  size: ListSize,
  motion: Motion,
  scroller: Scroller,
  navigation: Navigation,
  resize: (width: number) => void
) {
  const { phase, complete, openingAtEnd } = scroller;
  const { schedule: refresh, interrupt } = navigation;
  function remeasure(growing = false) {
    if (phase.current !== 'ready') return refresh();
    const follow = !size.animation && props.scrollToEndOnLayout && !size.scrolledAway;
    // A pending wheel request wins over growth until the Guest updates follow state.
    if (growing && !follow) return;
    size.recheckEnd = !!follow;
    refresh(size.offset);
  }
  return {
    ...historyLayoutEvents(props, size, remeasure, resize),
    ...dragEvents(size, scroller, navigation, remeasure),
    onScroll: (event: NativeSyntheticEvent<NativeScrollEvent>) => {
      const { contentOffset, contentSize } = event.nativeEvent;
      if (previousSample(size, contentOffset.y)) return;
      if (phase.current !== 'ready') {
        const wheel = props.nativeEndFollowing && !openingAtEnd && contentOffset.y !== size.offset;
        if (phase.current !== 'dragging' && !wheel) return;
        interrupt();
        size.scrolledAway = contentSize.height - size.viewport - contentOffset.y >= followThreshold;
        complete(contentOffset.y);
      }
      scroller.record(contentOffset.y);
      const movement = observeMovement(size, event.nativeEvent);
      const gap = contentSize.height - size.viewport - contentOffset.y;
      if (movement.reachedEnd || gap < followThreshold) size.scrolledAway = false;
      else if (movement.delta < 0) size.scrolledAway = true;
      trackMotion(motion, size, contentOffset.y, refresh);
      size.offset = contentOffset.y;
      if (props.nativeEndFollowing && movement.moved) interrupt();
      if (movement.reachedEnd) remeasure();
      else refresh(contentOffset.y, contentSize.height);
      props.onScroll?.(rowScrollEvent(event));
    },
  };
}
