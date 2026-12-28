import { expect, test } from 'bun:test';
import { indexRows } from '../../runtime/list-rows';

test('initial position, pinned rows, and Guest requests use stable keys in data order', () => {
  const data = ['a', 'b', 'c', 'd', 'e', 'f'];
  const rows = indexRows(data, value => value);
  expect(rows.ids).toEqual(data);
  expect(rows.select(undefined, 2, 'end', ['b'])).toEqual([1, 4, 5]);
  expect(rows.select(undefined, 2, 'start')).toEqual([0, 1]);
  expect(rows.select(['d', 'c', 'removed', 'd'], 1, 'end', ['e', 'c'])).toEqual([2, 3, 4]);
  expect(rows.select([], 2, 'start')).toEqual([]);
});

test('invalid keys never pair children by position', () => {
  expect(() => indexRows(['same', 'same'], id => id)).toThrow(/unique/);
  expect(() => indexRows([''], id => id)).toThrow(/non-empty/);
});

import React from 'react';
import { act, create } from 'react-test-renderer';
import { GuestRowList } from '../../runtime/list-rows';

test('keeps pinned rows across requests and filters stale IDs after replacement', async () => {
  const view = (data: string[], pinnedRowIds: string[]) => React.createElement(GuestRowList<string>, {
    renderInGuest: true,
    data, pinnedRowIds, initialNumToRender: 2, initialScrollPosition: 'end',
    keyExtractor: item => item,
    renderItem: ({item}) => React.createElement('Text', {testID:item}, item),
  });
  let tree: ReturnType<typeof create>;
  const props = () => tree.root.findByType('FlatList' as React.ElementType).props;
  try {
    const ids = ['a','b','c','d','e'];
    await act(async () => { tree = create(view(ids, ['b'])); });
    expect(props().renderedRowIds).toEqual(['b','d','e']);
    await act(async () => { props().onRenderRows(['e','c','missing','c']); });
    expect(props().renderedRowIds).toEqual(['b','c','e']);
    await act(async () => { tree.update(view(['b','c','new'], ['new'])); });
    expect(props().renderedRowIds).toEqual(['c','new']);
    expect(props().children.map((child: React.ReactElement) => child.key)).toEqual(['c','new']);
  } finally {
    await act(async () => { tree?.unmount(); });
  }
});
