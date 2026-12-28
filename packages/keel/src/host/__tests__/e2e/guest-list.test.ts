import { expect, test } from 'bun:test';
import React from 'react';
import { Text, View } from 'react-native';
import { act, create } from 'react-test-renderer';
import { Engine } from '../../engine';
import { FlatList } from '../../preset/components/flat-list';
import type { RowsFlatListProps } from '../../preset/components/flat-list-rows';
import { animationFrames } from '../animation-frames';
import { createTestContext, destroyTestContext } from './00-setup.test';
import { waitFor } from './helpers/test-utils';

test.each(['React.createElement', 'ReactJSXRuntime.jsx'])('%s keeps row data and renderItem behind the Guest boundary', async factory => {
  const ctx = createTestContext();
  try {
    await ctx.engine.loadBundle(`
      const React = require('react');
      const { render } = require('keel/reconciler');
      const { FlatList } = require('keel/guest');
      function App() {
        return ${factory}(FlatList, {
          testID: 'rows', data: ['a','b','c','d','e','f'].map(id => ({id})),
          initialNumToRender: 2, initialScrollPosition: 'end',
          keyExtractor: item => item.id, pinnedRowIds: ['b'], renderInGuest: true,
          renderItem: ({item}) => React.createElement('Text', {testID: 'item-' + item.id}, item.id)
        });
      }
      render(React.createElement(App), globalThis.__keel_sendBatch);
    `);
    const list = () => ctx.receiver.findByTestId('rows')?.props;
    await waitFor(() => !!list(), 2000);
    expect(list()?.data).toBeUndefined();
    expect(list()?.renderItem).toBeUndefined();
    expect(list()?.pinnedRowIds).toBeUndefined();
    expect(list()?.renderedRowIds).toEqual(['b', 'e', 'f']);
    const request = list()?.onRenderRows;
    if (typeof request !== 'function') throw new Error('Expected a Guest row callback.');
    request(['c', 'a', 'missing', 'c']);
    await waitFor(() => !!ctx.receiver.findByTestId('item-c'), 2000);
    expect(list()?.renderedRowIds).toEqual(['a', 'b', 'c']);
    expect(ctx.receiver.findByTestId('item-f')).toBeUndefined();
  } finally {
    await destroyTestContext(ctx);
  }
});

test.each(['fragment', 'component'])('a %s with multiple roots stays inside one row across the bridge', async kind => {
  const engine = new Engine({ sandbox: 'node-vm', debug: false });
  engine.register({
    FlatList: (props: RowsFlatListProps) => React.createElement(FlatList, { ...props, windowedRows: true }),
    Text, View,
  });
  const receiver = engine.createReceiver();
  const frames = animationFrames();
  let tree: ReturnType<typeof create> | undefined;
  try {
    await engine.loadBundle(`
      const React = require('react');
      const { render } = require('keel/reconciler');
      const { FlatList, Text } = require('keel/guest');
      const label = id => React.createElement(Text, { testID: id }, id);
      function Pair({item}) {
        return React.createElement(React.Fragment, null, label(item + '1'), label(item + '2'));
      }
      render(React.createElement(FlatList, {
        renderInGuest: true, testID: 'rows', data: ['a','b','c'], initialNumToRender: 2,
        keyExtractor: item => item,
        renderItem: row => ${kind === 'fragment' ? 'Pair(row)' : 'React.createElement(Pair, row)'}
      }), globalThis.__keel_sendBatch);
    `);
    await waitFor(() => !!receiver.findByTestId('b2'), 2000);
    const rows = () => tree!.root
      .findAll(node => typeof node.type === 'string' && node.props.nativeID === 'keel-history-row')
      .map(cell => cell.findAll(n => n.type === Text && n.props.testID).map(n => n.props.testID));
    await act(async () => { tree = create(receiver.render() as React.ReactElement); });
    expect(rows()).toEqual([['a1','a2'], ['b1','b2']]);
    const request = receiver.findByTestId('rows')!.props.onRenderRows;
    if (typeof request !== 'function') throw new Error('Expected a Guest row callback.');
    request(['c', 'b']);
    await waitFor(() => !!receiver.findByTestId('c2'), 2000);
    await act(async () => { tree!.update(receiver.render() as React.ReactElement); });
    expect(rows()).toEqual([['b1','b2'], ['c1','c2']]);
  } finally {
    await act(async () => { tree?.unmount(); });
    frames.restore();
    await engine.destroy();
  }
});
