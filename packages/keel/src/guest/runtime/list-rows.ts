import * as React from 'react';
import type { GuestFlatListProps } from '../../sdk';

export function indexRows<T>(data: readonly T[], keyExtractor: (item: T, index: number) => string) {
  const positions = new Map<string, number>();
  const ids = data.map((item, index) => {
    const id = keyExtractor(item, index);
    if (typeof id !== 'string' || !id)
      throw new TypeError('FlatList keys must be non-empty strings.');
    if (positions.has(id)) throw new TypeError('FlatList keys must be unique.');
    positions.set(id, index);
    return id;
  });
  function select(
    requested: readonly string[] | undefined,
    initial: number,
    position: 'start' | 'end',
    pinned: readonly string[] = []
  ) {
    const indexes = new Set<number>();
    const add = (id: string) => {
      const index = positions.get(id);
      if (index !== undefined) indexes.add(index);
    };
    const window = requested ?? (position === 'end' ? ids.slice(-initial) : ids.slice(0, initial));
    window.forEach(add);
    pinned.forEach(add);
    return [...indexes].sort((a, b) => a - b);
  }
  return { ids, select };
}

// Render item elements in the Guest. Only IDs and reconciled children cross the bridge.
export function GuestRowList<T>(props: GuestFlatListProps<T>) {
  const {
    data,
    keyExtractor,
    renderItem,
    pinnedRowIds,
    renderInGuest: _renderInGuest,
    initialNumToRender = 12,
    initialScrollPosition = 'start',
    ...list
  } = props;
  const [requested, setRequested] = React.useState<string[]>();
  const rows = React.useMemo(() => indexRows(data, keyExtractor), [data, keyExtractor]);
  if (!Number.isSafeInteger(initialNumToRender) || initialNumToRender < 1) {
    throw new RangeError('FlatList initialNumToRender must be a positive integer.');
  }
  const indexes = rows.select(requested, initialNumToRender, initialScrollPosition, pinnedRowIds);
  const children = indexes.map((index) => {
    const child = renderItem({ item: data[index]!, index }) as React.ReactNode;
    if (!React.isValidElement(child))
      throw new TypeError('FlatList renderItem must return an element.');
    // Fragments and components can produce any number of Host children.
    // Keep a single keyed boundary per row even when its contents change.
    const key = rows.ids[index]!;
    return typeof child.type === 'string'
      ? React.cloneElement(child, { key })
      : React.createElement('View', { key }, child);
  });
  return React.createElement(
    'FlatList',
    {
      ...list,
      initialNumToRender,
      initialScrollPosition,
      rowIds: rows.ids,
      renderedRowIds: indexes.map((index) => rows.ids[index]!),
      onRenderRows: setRequested,
    },
    children
  );
}
