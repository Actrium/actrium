import type { ListSize } from './flat-list-rows';
import { type HistoryLayout, rowWindow } from './list-window';

export type RowAlignment = { id: string; viewPosition: number; viewOffset: number };

export type RowJump = {
  id: string;
  inset: number;
  end: boolean;
  animated: boolean;
  alignment?: RowAlignment;
  origin: string[];
  ids: readonly string[];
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

export function createJump(
  ids: readonly string[],
  layout: HistoryLayout,
  size: ListSize,
  target: number | 'end',
  animated: boolean,
  alignment?: RowAlignment
): RowJump {
  const y = target === 'end' ? layout.offset(ids.length) : target;
  const top = Math.max(0, Math.min(y, layout.offset(ids.length) - size.viewport));
  const index = layout.indexAt(top);
  return {
    id: alignment?.id ?? (target === 'end' ? ids.at(-1)! : ids[index]!),
    inset: top - layout.offset(index),
    end: target === 'end',
    animated,
    alignment,
    origin: ids.slice(
      layout.indexAt(size.offset),
      layout.indexAt(size.offset + size.viewport, true) + 1
    ),
    ids,
  };
}

// An offset identifies the top row and its inset. An index identifies the requested
// row even when another row is at the top of the estimated viewport.
export function jumpOffset(jump: RowJump, layout: HistoryLayout, size: ListSize) {
  const end = Math.max(0, size.content - size.viewport);
  if (jump.end) return end;
  const index = layout.positions.get(jump.id)!;
  if (jump.alignment) {
    const y = alignedOffset(layout, index, size.viewport, jump.alignment);
    return Math.min(y, Math.max(0, layout.offset(jump.ids.length) - size.viewport));
  }
  const top = layout.offset(index);
  const length = Math.max(0, layout.offset(index + 1) - top - 1);
  return Math.min(end, top + Math.min(length, jump.inset));
}

// Keep the departure viewport while the Guest renders the target, never the gap.
export function jumpRows(jump: RowJump, layout: HistoryLayout, size: ListSize) {
  const top = jump.end ? layout.offset(jump.ids.length) : jumpOffset(jump, layout, size);
  const next = rowWindow(jump.ids, layout, top, size.viewport, 0);
  const origin = jump.origin.filter((id) => layout.positions.has(id));
  return [...new Set([...next.rows, ...origin, jump.id])];
}
