// VirtualizedList estimates both spacers from its changing average. In end-positioned
// history this can move every row when a single large document finishes layout.
// Keep one window of Guest rows and preserve the height of each evicted row.
const historyEstimate = 180;

// All row offsets are ScrollView content coordinates. Spacer heights use differences
// of offsets, so the container owns both paddings exactly once.
export function historyLayout(
  ids: readonly string[],
  measured: Map<string, number>,
  paddingTop = 0,
  paddingBottom = 0
) {
  const positions = new Map(ids.map((id, index) => [id, index]));
  let offsets: number[] = [];
  function offset(index: number) {
    if (!offsets.length) offsets.push(paddingTop);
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
  const height = () => offset(ids.length) + paddingBottom;
  const end = (viewport: number) => Math.max(0, height() - viewport);
  function visible(top: number, viewport: number) {
    return ids.slice(indexAt(top), indexAt(top + viewport, true) + 1);
  }
  return {
    ids,
    height,
    end,
    visible,
    offset,
    indexAt,
    positions,
    measured: (id: string) => measured.has(id),
    set(id: string, height: number) {
      if (measured.get(id) === height) return;
      measured.set(id, height);
      offsets = [];
    },
    invalidateOffscreen(mounted: ReadonlySet<string>) {
      for (const id of measured.keys()) if (!mounted.has(id)) measured.delete(id);
      offsets = [];
    },
  };
}

export type HistoryLayout = ReturnType<typeof historyLayout>;
export type HistoryWindow = {
  inset: number;
  first: number;
  index: number;
  count: number;
  rows: string[];
  pending?: boolean;
};

// Keep half a viewport on either side. Use measured heights for documents
// and the same estimate as the spacers for rows the Guest has not sent yet.
export function historyWindow(
  ids: readonly string[],
  layout: HistoryLayout,
  top: number,
  viewport: number,
  ahead = 0
) {
  const count = ids.length;
  const y = Math.max(0, Math.min(top, layout.end(viewport)));
  const first = layout.indexAt(y - viewport / 2 + Math.min(0, ahead));
  const end = layout.indexAt(y + viewport * 1.5 + Math.max(0, ahead), true) + 1;
  const index = layout.indexAt(y);
  return { first, index, inset: y - layout.offset(index), count, rows: ids.slice(first, end) };
}

// Never cap visible rows. Limit speculative work when many short cells fit on screen.
const defaultReserve = { screens: 2, maxRows: 12 };
const minExtraRows = 2;

// Estimated heights can fit many large documents in a small reserve. Stop at
// the first over-budget row on each side, keeping the visible interval intact.
function measuredEdge(
  ids: readonly string[],
  layout: HistoryLayout,
  visible: number,
  edge: number,
  budget: number
) {
  const direction = Math.sign(edge - visible);
  let remaining = budget;
  for (let i = visible; i !== edge; i += direction) {
    if (!layout.measured(ids[i + direction]!) && --remaining < 0) return i;
  }
  return edge;
}

export function rowWindow(
  ids: readonly string[],
  layout: HistoryLayout,
  top: number,
  height: number,
  ahead: number,
  unmeasuredRowLimit?: number,
  reserve: { screens: number; maxRows: number; batchSize?: number } = defaultReserve
): HistoryWindow {
  const count = ids.length;
  const y = Math.max(0, Math.min(top, layout.end(height)));
  const index = layout.indexAt(y);
  const last = layout.indexAt(y + height, true);
  const startY = y - height * reserve.screens + Math.min(0, ahead);
  const endY = y + height * (1 + reserve.screens) + Math.max(0, ahead);
  let first = Math.max(
    0,
    index - reserve.maxRows,
    Math.min(index - minExtraRows, layout.indexAt(startY))
  );
  let end = Math.min(
    count,
    last + 1 + reserve.maxRows,
    1 + Math.max(last + minExtraRows, layout.indexAt(endY, true))
  );
  const budget = reserve.batchSize ?? (ahead ? unmeasuredRowLimit : undefined);
  if (count && budget !== undefined) {
    first = measuredEdge(ids, layout, index, first, budget);
    end = measuredEdge(ids, layout, last, end - 1, budget) + 1;
  }
  return { first, index, inset: y - layout.offset(index), count, rows: ids.slice(first, end) };
}

export function scrollReserve(delta: number, elapsed: number, height: number, latency: number) {
  const projected = (Math.abs(delta) * latency) / Math.max(16, elapsed);
  return Math.sign(delta) * Math.min(height * 3, Math.max(0, projected - height * 2));
}

// Remember where a gesture started, not each row passed during the gesture.
// Only keep mounted IDs. The Guest still owns the contents of every retained row.
export function rememberVisibleRows(
  recent: Set<string>,
  previous: HistoryWindow,
  layout: HistoryLayout,
  height: number,
  rendered: readonly string[],
  limit: number
) {
  const { index, first, inset, rows } = previous;
  const end = layout.indexAt(layout.offset(index) + inset + height, true);
  const mounted = new Set(rendered);
  for (let i = index; i <= end && i < first + rows.length; i++) {
    const id = rows[i - first]!;
    if (!mounted.has(id)) continue;
    recent.delete(id);
    recent.add(id);
    if (recent.size > limit) recent.delete(recent.values().next().value!);
  }
}
