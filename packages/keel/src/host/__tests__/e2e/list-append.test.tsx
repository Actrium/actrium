import { expect, test } from 'bun:test';
import React from 'react';
import { Text } from 'react-native';
import { act, create } from 'react-test-renderer';
import { Engine } from '../../engine';
import { FlatList } from '../../preset/components/flat-list';
import type { RowsFlatListProps } from '../../preset/components/flat-list-rows';
import { animationFrames } from '../animation-frames';
import { waitFor } from './helpers/test-utils';

const guest = `
  const React = require('react');
  const { render } = require('keel/reconciler');
  const { FlatList, Text } = require('keel/guest');
  function App() {
    const [append, set] = React.useState(false);
    globalThis.appendRow = () => set(true);
    const data = Array.from({ length: append ? 101 : 100 }, (_, i) => 'r' + i);
    return React.createElement(FlatList, {
      testID: 'rows', renderInGuest: true, initialScrollPosition: 'end', data,
      keyExtractor: id => id, pinnedRowIds: data.slice(-2),
      scrollToEndOnLayout: append,
      scrollRequest: append ? { id: 1, target: 'end' } : undefined,
      renderItem: ({ item }) => React.createElement(Text, { testID: item }, item)
    });
  }
  render(React.createElement(App), globalThis.__keel_sendBatch);
`;

test('append keeps the reading viewport across Guest commits before jumping to the new tail', async () => {
  const { engine, receiver, sent } = createList();
  const frames = animationFrames();
  const moves: number[] = [];
  const calls = () => receiver.findByTestId('rows')!.props.renderedRowIds as string[];
  let tree: ReturnType<typeof create> | undefined;
  const native = () => tree!.root.findByProps({ nativeID: 'keel-history' }).props;
  const commit = () => act(async () => { tree!.update(receiver.render() as React.ReactElement); });
  const frame = () => act(async () => frames.flush());
  try {
    await engine.loadBundle(guest);
    await waitFor(() => !!receiver.findByTestId('rows'), 2000);
    await act(async () => {
      tree = create(receiver.render() as React.ReactElement, { createNodeMock: () => ({
        scrollTo: ({y}: {y: number}) => moves.push(y), scrollToEnd: () => moves.push(17550),
      }) });
    });
    await act(async () => {
      native().onLayout({ nativeEvent: { layout: { width: 600, height: 450 } } });
      native().onContentSizeChange(600, 18000);
    });
    await frame();
    await frame();
    await act(async () => native().onScroll({ nativeEvent: {
      contentOffset: { y: 3600 }, contentSize: { height: 18000 }, layoutMeasurement: { height: 450 },
    } }));
    await frame();
    await waitFor(() => calls().includes('r20'), 2000);
    await commit();
    engine.context!.extract<() => void>('appendRow')!();
    await waitFor(() => calls().includes('r100'), 2000);
    const before = sent.length;
    await commit();
    if (sent.at(-1)?.includes('r100')) await waitFor(() => calls().includes('r95'), 2000);
    expect(calls()).toContain('r20');
    await frame();
    await waitFor(() => calls().includes('r95'), 2000);
    expect(calls()).toContain('r20');
    for (const batch of sent.slice(before)) expect(batch).toContain('r20');
    expect(moves).toEqual([17550]);
  } finally {
    await act(async () => { tree?.unmount(); });
    frames.restore();
    await engine.destroy();
  }
});

function createList() {
  const engine = new Engine({ sandbox: 'node-vm', debug: false });
  const sent: string[][] = [];
  engine.register({ FlatList: (props: RowsFlatListProps) => (
    <FlatList {...props} windowedRows onRenderRows={keys => {
      sent.push(keys);
      return props.onRenderRows(keys);
    }} />
  ), Text });
  const receiver = engine.createReceiver();
  return { engine, receiver, sent };
}
