import { expect, test } from 'bun:test';
import React from 'react';
import { Platform } from 'react-native';
import { act, create } from 'react-test-renderer';
import { animationFrames } from '../../__tests__/animation-frames';
import { Receiver } from '../../receiver';
import { ComponentRegistry } from '../../registry';
import { FlatList } from './flat-list';

function dragReceiver() {
  const registry = new ComponentRegistry();
  registry.register('FlatList', FlatList);
  registry.register('Text', () => null);
  const receiver = new Receiver(registry, () => {}, () => {});
  const ids = Array.from({ length: 100 }, (_, i) => String(i));
  const ready: number[] = [];
  const props = {
    rowIds: ids, renderedRowIds: ids.slice(0,8), windowedRows: true,
    nativeEndFollowing: String(Platform.OS) === 'macos',
    scrollRequest: { id: 1, target: 9000 }, onRenderRows() {},
    onInitialScrollComplete: ({y}: {y: number}) => ready.push(y),
  };
  receiver.applyBatch({ version: 1, batchId: 1, operations: [
    { op: 'CREATE', type: 'FlatList', id: 1, props },
    { op: 'APPEND', id: 0, parentId: 0, childId: 1 },
    ...ids.slice(0,8).flatMap((id, i) => [
      {op: 'CREATE' as const, type: '__TEXT__', id: i+2, props: { text: id }},
      {op: 'APPEND' as const, id: 1, parentId: 1, childId: i+2},
    ]),
  ] });
  function replace() {
    receiver.applyBatch({version:1,batchId:2,operations:[
      {op:'UPDATE',id:1,props:{...props,rowIds:[...ids.slice(0,-1),'replacement'],scrollRequest:{id:2,target:40}}},
    ]});
  }
  return { ready, replace, render: () => receiver.render() as React.ReactElement };
}

const cases = ['macos', 'ios', 'android'].flatMap(os =>
  ['end only', 'single', 'multiple'].map(samples => ({ os, samples }))
);

test.each(cases)('$os delivers a $samples drag across a Receiver replacement and accepts the next jump', async ({os, samples}) => {
  const saved = Platform.OS;
  Object.assign(Platform, { OS: os });
  const guest = dragReceiver();
  const frames = animationFrames();
  const moves: number[] = [];
  let list: ReturnType<typeof create>;
  const native = () => list.root.findByProps({nativeID:'keel-history'}).props;
  const flush = () => act(async () => frames.flush());
  try {
    await act(async () => {
      list = create(guest.render(), {createNodeMock: () => ({
        scrollTo: ({y}: {y:number}) => moves.push(y)
      })});
    });
    await act(async () => {
      native().onLayout({nativeEvent:{layout:{width:600,height:450}}});
      native().onContentSizeChange(600,18000);
      for (const row of list.root.findAll(n=>typeof n.type==='string' && n.props.nativeID==='keel-history-row'))
        row.props.onLayout({nativeEvent:{layout:{height:180}}});
    });
    await flush();
    const end = {nativeEvent:{contentOffset:{x:0,y:280},contentSize:{height:18000},layoutMeasurement:{height:450}}};
    await act(async () => {
      native().onScrollBeginDrag();
      guest.replace();
      if (samples !== 'end only') native().onScroll(end);
      if (samples === 'multiple') end.nativeEvent.contentOffset = {x:0, y:320};
      native().onScrollEndDrag(end);
    });
    expect(guest.ready).toEqual([]);
    await act(async () => list.update(guest.render()));
    await flush();
    await act(async () => list.update(guest.render()));
    await flush();
    expect({ready:guest.ready,moves}).toEqual({ready:[samples === 'multiple' ? 320 : 280],moves:[40]});
  } finally {
    await act(async () => { list?.unmount(); });
    frames.restore();
    Object.assign(Platform, { OS: saved });
  }
});
