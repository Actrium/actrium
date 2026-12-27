import { expect, test } from 'bun:test';
import React from 'react';
import { Platform, Text } from 'react-native';
import { act, create } from 'react-test-renderer';
import type { ScrollRequest } from '../../../shared/style-types';
import { animationFrames } from '../../__tests__/animation-frames';
import { FlatList } from './flat-list';

const platforms = ['ios', 'android', 'macos', 'windows'] as const;
const ids = Array.from({ length: 100 }, (_, index) => String(index));
const tail = ids.slice(-2);
type Options = {
  os: typeof platforms[number];
  padding?: { paddingVertical?: number; paddingTop?: number; paddingBottom?: number };
  wide?: boolean;
  start?: boolean;
  follow?: boolean;
  data?: string[];
};

function renderList({ os, padding, follow = false, wide, start, data = ids }: Options) {
  const ref = React.createRef<React.ComponentRef<typeof FlatList>>();
  const moves: number[] = [];
  const requests: string[][] = [];
  let list: ReturnType<typeof create>;
  let height = 0;
  const width = wide ? 800 : 600;
  const tree = (rows: string[], request?: ScrollRequest) => (
    <FlatList ref={ref} rowIds={data} renderedRowIds={rows} windowedRows={os !== 'windows'}
      initialScrollPosition={start ? 'start' : 'end'} nativeEndFollowing={os === 'macos'}
      scrollToEndOnLayout={follow} contentContainerStyle={padding} scrollRequest={request}
      onRenderRows={keys => requests.push(keys)}>
      {rows.map(id => <Text key={id}>{id}</Text>)}
    </FlatList>
  );
  const native = () => list.root.findByProps({ nativeID: 'keel-history' }).props;
  const content = (h: number) => {
    height = h;
    native().onContentSizeChange(width, h);
  };
  const mount = () => act(async () => {
    list = create(tree(data.slice(-8)), { createNodeMock: () => ({
      scrollTo: ({ y }: { y: number }) => moves.push(y),
      // RCTScrollView infers the horizontal axis from the content width.
      scrollToEnd: () => moves.push(os === 'ios' && width > 600 ? 0 : Math.max(0, height - 450)),
    }) });
  });
  const layout = (h: number) => act(async () => {
    native().onLayout({ nativeEvent: { layout: { width: 600, height: 450 } } });
    content(h);
  });
  const update = (rows: string[], request?: ScrollRequest) =>
    act(async () => { list.update(tree(rows, request)); });
  const measure = (heights: Record<string, number> = {}) => act(async () => {
    const cells = list.root.findAll(n => typeof n.type === 'string' && n.props.nativeID === 'keel-history-row');
    for (const cell of cells) {
      const id = cell.findByType(Text).props.children;
      cell.props.onLayout({ nativeEvent: { layout: { height: heights[id] ?? 180 } } });
    }
  });
  const close = () => act(async () => { list?.unmount(); });
  return { ref, moves, requests, mount, layout, native, content, update, measure, close };
}

async function check(
  options: Options,
  height: number,
  run: (list: ReturnType<typeof renderList>, flush: () => Promise<void>) => Promise<void>
) {
  const os = Platform.OS;
  Object.assign(Platform, { OS: options.os });
  const frames = animationFrames();
  const list = renderList(options);
  const flush = async () => { await act(async () => frames.flush()); };
  try {
    await list.mount();
    await list.layout(height);
    await flush();
    await flush();
    await run(list, flush);
  } finally {
    await list.close();
    frames.restore();
    Object.assign(Platform, { OS: os });
  }
}

test('iOS wide content stays vertical on opening, growth and explicit end jumps', () =>
  check({ os: 'ios', wide: true, follow: true }, 18000, async (list, flush) => {
    await list.measure();
    await act(async () => list.content(18120));
    await flush();
    list.ref.current!.scrollToEnd({ animated: false });
    await flush();
    expect(list.moves).toEqual([17550, 17670, 17670]);
  })
);

test.each(['ios', 'android'] as const)('%s follows a short top-starting list as it grows', os =>
  check({ os, data: ['a', 'b'], start: true, follow: true }, 360, async (list, flush) => {
    await act(async () => list.content(890));
    await flush();
    expect(list.moves).toEqual([0, 440]);
  })
);

for (const os of platforms) {
  test.each(['offset', 'request'])(`${os} preserves vertical padding for a numeric %s`, method =>
    check({ os, padding: { paddingVertical: 16 } }, 18032, async (list, flush) => {
      await list.measure();
      if (method === 'offset') list.ref.current!.scrollToOffset({ offset: 17582, animated: false });
      else await list.update(ids.slice(-8), { id: 1, target: 17582 });
      await flush();
      await flush();
      expect(list.moves).toEqual([17582, 17582]);
    })
  );

  test(`${os} recomputes the centered row after layout`, () =>
    check({ os }, 18000, async (list, flush) => {
      list.ref.current!.scrollToIndex({ index: 50, viewPosition: 0.5, animated: false });
      await flush();
      await list.update(list.requests.at(-1)!);
      await list.measure({ '49': 1000 });
      await act(async () => list.content(18820));
      await flush();
      expect(list.moves).toEqual([17550, 9685]);
    })
  );

  test(`${os} uses the top edge for row alignment with unequal padding`, () =>
    check({ os, padding: { paddingTop: 24, paddingBottom: 8 } }, 18032, async (list, flush) => {
      list.ref.current!.scrollToItem({ item: '50', viewPosition: 0.5, viewOffset: 10 });
      await flush();
      await list.update(list.requests.at(-1)!);
      await list.measure();
      await flush();
      expect(list.moves).toEqual([17582, 8879]);
    })
  );

  test(`${os} waits for the whole destination viewport when only the tail is pinned`, () =>
    check({ os }, 17740, async (list, flush) => {
      const heights = { '98': 50, '99': 50 };
      await list.measure(heights);
      await act(async () => list.native().onScroll({ nativeEvent: {
        contentOffset: { x: 0, y: 3600 }, contentSize: { width: 600, height: 17740 },
        layoutMeasurement: { width: 600, height: 450 },
      } }));
      await flush();
      await list.update([...list.requests.at(-1)!, ...tail]);
      await list.measure(heights);
      await flush();
      list.ref.current!.scrollToEnd({ animated: false });
      await flush();
      const target = list.requests.at(-1)!;
      expect(list.moves).toEqual([17290]);
      expect(target).toContain('20');
      expect(target).toContain('97');
      expect(target).not.toContain('55');
      await list.update(target.filter(id => id !== '97'));
      await list.measure(heights);
      await flush();
      expect(list.moves).toEqual([17290]);
      await list.update(target);
      await list.measure(heights);
      await flush();
      expect(list.moves).toEqual([17290, 17290]);
    })
  );
}

test.each(platforms)('%s extends a jump window when the first measurements uncover more rows', os =>
  check({ os }, 18000, async (list, flush) => {
    list.ref.current!.scrollToIndex({ index: 50, animated: false });
    await flush();
    const heights: Record<string, number> = {};
    for (let pass = 0; pass < 5 && list.moves.length === 1; pass++) {
      const requested = list.requests.at(-1)!;
      expect(requested).toContain('50');
      expect(requested).not.toContain('75');
      await list.update(requested);
      for (const id of requested) if (+id >= 50 && +id < 80) heights[id] = 30;
      await list.measure(heights);
      await list.content(18000 - Object.keys(heights).length * 150);
      await flush();
      if (!requested.includes('64')) expect(list.moves).toEqual([17550]);
    }
    expect(list.moves).toEqual([17550, 9000]);
  })
);
