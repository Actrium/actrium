import { expect, test } from 'bun:test';
import React from 'react';
import { Text } from 'react-native';
import { act, create } from 'react-test-renderer';
import type { ScrollRequest } from '../../../shared/style-types';
import { animationFrames } from '../../__tests__/animation-frames';
import { FlatList } from './flat-list';

const ids = Array.from({ length: 100 }, (_, index) => String(index));
const origin = ids.slice(0, 4);
const tail = ids.slice(-4);

function windowedList(end: boolean, request?: ScrollRequest) {
  const requests: string[][] = [];
  const moves: (number | 'end')[] = [];
  const initial: number[] = [];
  const ref = React.createRef<React.ComponentRef<typeof FlatList>>();
  const tree = (data: string[], rows: string[], follow = end) => (
    <FlatList ref={ref} rowIds={data} renderedRowIds={rows} windowedRows
      initialScrollPosition={end ? 'end' : 'start'} scrollToEndOnLayout={follow}
      scrollRequest={request} onInitialScrollComplete={({ y }) => initial.push(y)}
      onRenderRows={keys => requests.push(keys)}>
      {rows.map(id => <Text key={id}>{id}</Text>)}
    </FlatList>
  );
  let list: ReturnType<typeof create>;
  const native = () => list.root.findByProps({ nativeID: 'keel-history' }).props;
  const update = (data: string[], rows: string[], follow = end) =>
    act(async () => { list.update(tree(data, rows, follow)); });
  const content = (height: number) => act(async () => { native().onContentSizeChange(600, height); });
  const scroll = (y: number, height = 18000) => act(async () => {
    native().onScroll({ nativeEvent: {
      contentOffset: { x: 0, y }, contentSize: { width: 600, height },
      layoutMeasurement: { width: 600, height: 450 },
    } });
  });
  const measure = (heights: Record<string, number> = {}) => act(async () => {
    const cells = list.root.findAll(n => typeof n.type === 'string' && n.props.nativeID === 'keel-history-row');
    for (const cell of cells) {
      const height = heights[cell.props.children.props.children] ?? 180;
      cell.props.onLayout({ nativeEvent: { layout: { height } } });
    }
  });
  const mount = () => act(async () => {
    list = create(tree(ids, end ? tail : origin), { createNodeMock: () => ({
      scrollTo: ({ y }: { y: number }) => moves.push(y),
      scrollToEnd: () => moves.push('end'),
    }) });
  });
  const layout = () => act(async () => {
    native().onLayout({ nativeEvent: { layout: { width: 600, height: 450 } } });
    native().onContentSizeChange(600, 18000);
  });
  const close = () => act(async () => { list?.unmount(); });
  return { mount, layout, ref, moves, initial, requests, update, scroll, measure, content, close };
}

async function checkList(
  run: (list: ReturnType<typeof windowedList>, flush: () => Promise<void>) => Promise<void>,
  end = false,
  request?: ScrollRequest
) {
  const frames = animationFrames();
  const flush = async () => { await act(async () => frames.flush()); };
  const list = windowedList(end, request);
  try {
    await list.mount();
    await list.layout();
    if (request) await list.measure();
    await flush();
    await flush();
    await run(list, flush);
  } finally {
    await list.close();
    frames.restore();
  }
}

test('prepending history during a jump keeps the requested ID and resumes window updates', () =>
  checkList(async (list, flush) => {
    list.ref.current!.scrollToIndex({ index: 50, animated: false });
    expect(list.requests.at(-1)).toContain('50');
    const data = ['older', ...ids];
    await list.update(data, origin);
    const requested = list.requests.at(-1)!;
    expect(requested).toContain('50');
    expect(requested).toContain('0');
    expect(requested).not.toContain('25');
    await list.update(data, data.filter(id => requested.includes(id)));
    await list.content(18180);
    await list.measure();
    await flush();
    expect(list.moves).toEqual([0, 9180]);
    await list.scroll(4000, 18180);
    await flush();
    expect(list.requests.at(-1)).toContain('21');
  })
);

test('removing a pending target releases the window without a stale jump', () =>
  checkList(async (list, flush) => {
    list.ref.current!.scrollToIndex({ index: 50 });
    await list.update(ids.filter(id => id !== '50'), origin);
    await list.content(17820);
    await list.scroll(3600, 17820);
    await flush();
    expect(list.requests.at(-1)).toContain('20');
    expect(list.moves).toEqual([0]);
  })
);

test('scrollToIndex stays on the last row when the estimated top row grows', () =>
  checkList(async (list, flush) => {
    list.ref.current!.scrollToIndex({ index: 99, animated: false });
    await list.update(ids, ids.filter(id => list.requests.at(-1)!.includes(id)));
    await list.measure({ '97': 1000 });
    await list.content(18820);
    await flush();
    expect(list.moves).toEqual([0, 18370]);
  })
);

test('scrollToItem reapplies the requested alignment and offset after layout', () =>
  checkList(async (list, flush) => {
    list.ref.current!.scrollToItem({ item: '50', viewPosition: 0.5, viewOffset: 30 });
    await list.update(ids, ids.filter(id => list.requests.at(-1)!.includes(id)));
    await list.measure({ '49': 500, '50': 300 });
    await list.content(18440);
    await flush();
    expect(list.moves).toEqual([0, 9215]);
  })
);

test('following an appended row sends a native command even when its height matches the estimate', () =>
  checkList(async (list, flush) => {
    await list.update([...ids, '100'], [...tail, '100']);
    await list.content(18180);
    await flush();
    await list.content(18180);
    await flush();
    expect(list.moves).toEqual([17550, 17730]);
  }, true)
);

test('a top-starting list honors the first scroll request exactly once', () =>
  checkList(async (list, flush) => {
    await list.update(ids, origin);
    await flush();
    expect(list.moves).toEqual([200]);
    expect(list.initial).toEqual([200]);
  }, false, { id: 1, target: 200 })
);

test('initial end positioning still takes precedence over the opening request', () =>
  checkList(async (list, flush) => {
    await list.update(ids, tail);
    await flush();
    expect(list.moves).toEqual([17550]);
    expect(list.initial).toEqual([17550]);
  }, true, { id: 1, target: 200 })
);

test('only an explicit follow transition resumes following after the user scrolls up', () =>
  checkList(async (list, flush) => {
    await list.scroll(16900);
    await flush();
    await list.update(ids, tail, true);
    await list.content(18100);
    await flush();
    expect(list.moves).toEqual([17550]);
    await list.update(ids, tail, false);
    await list.update(ids, tail, true);
    await list.content(18200);
    await flush();
    expect(list.moves).toEqual([17550, 17750]);
  }, true)
);

test('a pending end jump follows the latest tail and ignores the previous layout callback', () =>
  checkList(async (list, flush) => {
    list.ref.current!.scrollToEnd({ animated: false });
    const count = list.requests.length;
    const requested = ids.filter(id => list.requests.at(-1)!.includes(id));
    await list.update([...ids], requested);
    expect(list.requests).toHaveLength(count);
    await list.measure();
    const data = [...ids, '100'];
    await list.update(data, requested);
    await flush();
    expect(list.moves).toEqual([0]);
    expect(list.requests.at(-1)).toContain('100');
    await list.update(data, data.filter(id => list.requests.at(-1)!.includes(id)));
    await list.content(18180);
    await list.measure();
    await flush();
    expect(list.moves).toEqual([0, 17730]);
  })
);

test('a measured destination removed before the next frame cannot move the reader', () =>
  checkList(async (list, flush) => {
    list.ref.current!.scrollToIndex({ index: 50 });
    const requested = ids.filter(id => list.requests.at(-1)!.includes(id));
    await list.update(ids, requested);
    await list.measure();
    await list.update(ids.filter(id => id !== '50'), origin);
    await flush();
    expect(list.moves).toEqual([0]);
    await list.scroll(5400, 17820);
    await flush();
    expect(list.requests.at(-1)).toContain('30');
  })
);

test('the first distant request waits for the destination before reporting the initial offset', () =>
  checkList(async (list, flush) => {
    expect(list.requests.at(-1)).toContain('50');
    expect(list.moves).toEqual([]);
    expect(list.initial).toEqual([]);
    await list.update(ids, list.requests.at(-1)!);
    await list.measure();
    await flush();
    expect(list.moves).toEqual([9000]);
    expect(list.initial).toEqual([9000]);
  }, false, { id: 1, target: 9000 })
);
