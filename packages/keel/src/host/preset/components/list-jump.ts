import type { NativeScrollEvent } from 'react-native';
import type { ListSize } from './flat-list-rows';
import type { HistoryLayout } from './list-window';

type RowAlignment = { id: string; viewPosition: number; viewOffset: number };
type OffsetAnchor = { id: string; inset: number };
export type JumpTarget = number | 'end' | RowAlignment;

export type RowJump = {
  target: 'end' | RowAlignment | OffsetAnchor;
  animated: boolean;
  origin: string[];
};

export function alignedOffset(
  layout: HistoryLayout,
  index: number,
  viewport: number,
  { viewPosition, viewOffset }: RowAlignment
) {
  const top = layout.offset(index);
  const length = layout.offset(index + 1) - top;
  return Math.max(0, top - viewPosition * (viewport - length) - viewOffset);
}

// Only pixel requests need an anchor. A row alignment stays attached to its ID
// through reflow, and an end request always tracks the latest tail.
export function createJump(
  layout: HistoryLayout,
  size: ListSize,
  target: JumpTarget,
  animated: boolean
): RowJump {
  const origin = layout.visible(size.offset, size.viewport);
  if (typeof target !== 'number') return { target, origin, animated };
  const top = Math.max(0, Math.min(target, layout.end(size.viewport)));
  const index = layout.indexAt(top);
  const anchor = { id: layout.ids[index]!, inset: top - layout.offset(index) };
  return { target: anchor, origin, animated };
}

function rowTarget(target: OffsetAnchor | RowAlignment, layout: HistoryLayout, viewport: number) {
  const index = layout.positions.get(target.id);
  if (index === undefined) return;
  if ('viewPosition' in target) return alignedOffset(layout, index, viewport, target);
  const top = layout.offset(index);
  const length = Math.max(0, layout.offset(index + 1) - top - 1);
  return Math.max(0, top + Math.min(length, target.inset));
}

// A pinned tail can be shorter than a screen. Re-evaluate the whole viewport
// after each layout since smaller rows may expose more unmounted neighbours.
export function resolveJump(
  { target, animated }: RowJump,
  layout: HistoryLayout,
  size: ListSize,
  mounted: ReadonlySet<string>
) {
  const end = layout.end(size.viewport);
  const offset = target === 'end' ? end : rowTarget(target, layout, size.viewport);
  if (offset === undefined || !layout.ids.length) return;
  const top = Math.min(end, offset);
  const visible = layout.visible(top, size.viewport);
  const ready = visible.every((id) => mounted.has(id) && layout.measured(id));
  const y = target === 'end' ? Math.max(0, size.content - size.viewport) : top;
  return { top, y, ready, end: target === 'end', animated };
}

// Keep the current screen through the destination commit without rendering the gap.
export function jumpRows(jump: RowJump, layout: HistoryLayout, rows: string[]) {
  const next = new Set(rows);
  for (const id of jump.origin) if (layout.positions.has(id)) next.add(id);
  if (jump.target !== 'end') next.add(jump.target.id);
  return [...next];
}

export type ScrollAnimation = {
  offset: number;
  direction: number;
  target: number;
  rows: string[];
};

// The native command starts the trip. Keep the measured destination through
// intermediate Guest commits, while the ordinary window tracks the native offset.
export function startAnimation(
  layout: HistoryLayout,
  size: ListSize,
  from: number,
  destination: NonNullable<ReturnType<typeof resolveJump>>
) {
  const { y, top, animated } = destination;
  if (!animated || y === from) return;
  size.animation = {
    offset: from,
    direction: Math.sign(y - from),
    target: y,
    rows: layout.visible(top, size.viewport),
  };
  size.offset = from;
}

export function retainDestination(size: ListSize, layout: HistoryLayout, rows: string[]) {
  if (!size.animation) return rows;
  const keep = size.animation.rows.filter((id) => layout.positions.has(id));
  return [...new Set([...rows, ...keep])];
}

function distanceToTarget(animation: ScrollAnimation, event: NativeScrollEvent) {
  const end = Math.max(0, event.contentSize.height - event.layoutMeasurement.height);
  return animation.direction * (Math.min(animation.target, end) - event.contentOffset.y);
}

// Momentum events have no request ID. An earlier command can finish in transit.
export function arrived(size: ListSize, event: NativeScrollEvent) {
  return !!size.animation && Math.abs(distanceToTarget(size.animation, event)) <= 0.5;
}

export function observeMovement(size: ListSize, event: NativeScrollEvent) {
  const previous = size.observed ?? size;
  const offset = event.contentOffset.y;
  const content = event.contentSize.height;
  const viewport = event.layoutMeasurement.height;
  const delta = offset - previous.offset;
  const extent = content - viewport - (previous.content - previous.viewport);
  size.observed = { offset, content, viewport };

  // Reflow can move the reading position by exactly the change in scroll range.
  // A wheel event may also arrive while the tail is still growing.
  const moved = offset !== size.offset && delta !== 0 && Math.abs(delta - extent) > 0.5;
  const animation = size.animation;
  if (!animation) return { delta, moved };
  const remaining = distanceToTarget(animation, event);
  const reversing = (offset - animation.offset) * animation.direction < 0;
  animation.offset = offset;
  if (remaining <= 0.5 || (moved && reversing)) size.animation = undefined;
  return { delta, moved: moved && (reversing || remaining < -0.5) };
}
