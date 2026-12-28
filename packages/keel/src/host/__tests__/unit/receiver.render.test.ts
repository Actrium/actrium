import { expect, test } from 'bun:test';
import type { ReactElement } from 'react';
import { Receiver } from '../../receiver';
import { ComponentRegistry } from '../../registry';
import type { Operation } from '../../types';

function history() {
  const registry = new ComponentRegistry();
  registry.register('View', () => null);
  registry.register('Text', () => null);
  const receiver = new Receiver(
    registry,
    () => {},
    () => {}
  );
  let batchId = 0;
  const apply = (...operations: Operation[]) => {
    const stats = receiver.applyBatch({ version: 1, batchId: ++batchId, operations });
    expect(stats.failed).toBe(0);
    return receiver.render() as ReactElement<{ children: ReactElement<{ children: string }>[] }>;
  };
  const root = apply(
    { op: 'CREATE', type: 'View', id: 1, props: {} },
    { op: 'CREATE', type: 'View', id: 2, props: {} },
    { op: 'CREATE', type: '__TEXT__', id: 3, props: { text: 'live' } },
    { op: 'CREATE', type: '__TEXT__', id: 4, props: { text: 'saved' } },
    { op: 'APPEND', id: 0, parentId: 0, childId: 1 },
    { op: 'APPEND', id: 0, parentId: 1, childId: 2 },
    { op: 'APPEND', id: 0, parentId: 1, childId: 3 },
    { op: 'APPEND', id: 0, parentId: 2, childId: 4 }
  );
  return { registry, receiver, apply, root };
}

test('a streamed change only rebuilds the path to the changed message', () => {
  const { root, apply } = history();
  const next = apply({ op: 'TEXT', id: 3, text: 'live reply' });
  expect(next.props.children[0]).toBe(root.props.children[0]);
  expect(next.props.children[1]?.props.children).toBe('live reply');
  const changed = apply({ op: 'UPDATE', id: 4, props: { text: 'edited' } });
  expect(changed.props.children[0]).not.toBe(next.props.children[0]);
  expect(changed.props.children[1]).toBe(next.props.children[1]);
});

test('order, removal, node reuse and registration changes reach the next render', () => {
  const { root, apply, registry, receiver } = history();
  const reordered = apply({ op: 'REORDER', id: 1, parentId: 1, childIds: [3, 2] });
  expect(reordered.props.children[1]).toBe(root.props.children[0]);
  const replacement = () => null;
  registry.unregister('Text');
  registry.register('Text', replacement);
  const changed = apply();
  expect(changed.props.children[0]?.type).toBe(replacement);
  expect(changed.props.children[1]).not.toBe(reordered.props.children[1]);
  const reused = apply(
    { op: 'DELETE', id: 3 },
    { op: 'CREATE', id: 3, type: '__TEXT__', props: { text: 'new' } },
    { op: 'APPEND', id: 0, childId: 3, parentId: 1 }
  );
  expect(reused.props.children[1]?.props.children).toBe('new');
  receiver.clear();
  expect(receiver.render()).toBeNull();
});

test('a pending row request follows the active Guest callback but never a replacement list', () => {
  const { registry, receiver, apply } = history();
  registry.register('FlatList', () => null);
  const calls: string[] = [];
  const create = (version: string): Operation => ({
    op: 'CREATE',
    type: 'FlatList',
    id: 5,
    props: { rowIds: ['a'], onRenderRows: (ids: string[]) => calls.push(version, ...ids) },
  });
  const append = { op: 'APPEND', id: 1, parentId: 1, childId: 5 } as const;
  const list = apply(create('initial'), append).props.children[2]!;
  const request = (list.props as unknown as { onRenderRows: (ids: string[]) => void }).onRenderRows;
  // The receiver releases the old callback during applyBatch. The native
  // frame still holds the last committed React props until the next commit.
  receiver.applyBatch({
    version: 1,
    batchId: 2,
    operations: [
      { op: 'UPDATE', id: 5, props: { onRenderRows: (ids: string[]) => calls.push('current', ...ids) } },
    ],
  });
  request(['a']);
  expect(calls).toEqual(['current', 'a']);
  apply({ op: 'DELETE', id: 5 }, create('reused'), append);
  request(['a']);
  expect(calls).toEqual(['current', 'a']);
});

test('the last native scroll event reaches the live Guest during a stream update', () => {
  const { registry, apply } = history();
  registry.register('FlatList', () => null);
  const events: string[] = [];
  const list = apply(
    {
      op: 'CREATE', type: 'FlatList', id: 5,
      props: { rowIds: ['a'], onRenderRows: () => {}, onScroll: () => events.push('old') },
    },
    { op: 'APPEND', id: 1, parentId: 1, childId: 5 }
  ).props.children[2]!;
  const { onScroll } = list.props as unknown as { onScroll: (event: { y: number }) => void };
  apply({ op: 'UPDATE', id: 5, props: { onScroll: ({ y }: { y: number }) => events.push(String(y)) } });
  onScroll({ y: 412 });
  expect(events).toEqual(['412']);
  apply({ op: 'UPDATE', id: 5, props: {}, removedProps: ['onScroll'] });
  onScroll({ y: 416 });
  expect(events).toEqual(['412']);
});

function rowEvents(ids: string[]) {
  const { registry, receiver, apply } = history();
  registry.register('FlatList', () => null);
  const events: string[] = [];
  const props = (rowIds: string[], version: string) => ({
    rowIds,
    onRenderRows: (rows: string[]) => events.push(version + '/request/' + rows.join(',')),
    onRowLayout: (id: string) => events.push(version + '/row/' + id),
    onScroll: () => events.push(version + '/scroll'),
    onLayout: () => events.push(version + '/layout'),
    onContentSizeChange: () => events.push(version + '/content'),
    onInitialScrollComplete: () => events.push(version + '/initial'),
  });
  const initial = apply(
    { op: 'CREATE', type: 'FlatList', id: 5, props: props(ids, 'old') },
    { op: 'APPEND', id: 1, parentId: 1, childId: 5 }
  ).props.children[2]!.props as unknown as ReturnType<typeof props>;
  const update = (next: string[]) => {
    const op = { op: 'UPDATE', id: 5, props: props(next, 'new') } as const;
    expect(receiver.applyBatch({ version: 1, batchId: 3, operations: [op] }).failed).toBe(0);
  };
  const fire = () => {
    initial.onRenderRows(ids);
    initial.onRowLayout(ids[0]!);
    initial.onScroll();
    initial.onLayout();
    initial.onContentSizeChange();
    initial.onInitialScrollComplete();
  };
  return { initial, update, fire, events, apply };
}

test('a reused FlatList cannot route old events into another dataset before React commits', () => {
  const { update, fire, events, apply } = rowEvents(['a']);
  update(['b']);
  fire();
  expect(events).toEqual([]);
  const current = apply().props.children[2]!.props as unknown as { onRenderRows(ids: string[]): void };
  current.onRenderRows(['b']);
  expect(events).toEqual(['new/request/b']);
});

test('reordering or restoring earlier IDs cannot revive an obsolete list snapshot', () => {
  const { update, fire, events } = rowEvents(['a', 'b']);
  update(['b', 'a']);
  fire();
  update(['a', 'b']);
  fire();
  expect(events).toEqual([]);
});

test('fresh arrays with the same IDs and tail appends keep pending requests and scroll events', () => {
  const { initial, update, fire, events } = rowEvents(['a', 'b']);
  update(['a', 'b']);
  fire();
  update(['a', 'b', 'c']);
  initial.onRenderRows(['b']);
  initial.onScroll();
  expect(events).toEqual([
    'new/request/a,b', 'new/row/a', 'new/scroll', 'new/layout', 'new/content', 'new/initial',
    'new/request/b', 'new/scroll',
  ]);
});

test('switching to a data-backed list invalidates pending Guest row events', () => {
  const { apply, fire, events } = rowEvents(['a']);
  apply({
    op: 'UPDATE', id: 5, props: { data: ['a'], onScroll: () => events.push('data') },
    removedProps: ['rowIds', 'onRenderRows'],
  });
  fire();
  expect(events).toEqual([]);
});

test('a change outside a pending window preserves the request for rows still in place', () => {
  const { initial, update, events } = rowEvents(['a', 'b', 'c']);
  update(['a', 'b', 'replacement']);
  initial.onRenderRows(['a', 'b']);
  initial.onRenderRows(['b', 'c']);
  initial.onRowLayout('c');
  initial.onScroll();
  expect(events).toEqual(['new/request/a,b']);
});

test('an empty list or a removed row cannot send stale requests after population', () => {
  const { initial, update, events } = rowEvents([]);
  update(['added']);
  initial.onRenderRows([]);
  initial.onScroll();
  expect(events).toEqual([]);
  const next = rowEvents(['added']);
  next.initial.onRowLayout('removed');
  next.initial.onRenderRows(['added', 'removed']);
  expect(next.events).toEqual([]);
});
