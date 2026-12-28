import { expect, test } from 'bun:test';
import React from 'react';
import { Platform, Text } from 'react-native';
import { act, create } from 'react-test-renderer';
import type { ScrollRequest } from '../../../shared/style-types';
import { animationFrames } from '../../__tests__/animation-frames';
import { skippedRowCallback } from '../../receiver/row-callback';
import { FlatList } from './flat-list';

const platforms = ['ios', 'android', 'macos', 'windows'] as const;
const ids = Array.from({ length: 100 }, (_, index) => String(index));
const tail = ids.slice(-2);
type Options = {
  os: typeof platforms[number];
  padding?: { width?: number; paddingVertical?: number; paddingTop?: number; paddingBottom?: number };
  wide?: boolean;
  start?: boolean;
  follow?: boolean;
  data?: string[];
  opening?: ScrollRequest;
  skip?: (rows: string[]) => boolean;
};

function renderList({ os, padding, follow = false, wide, start, data = ids, opening, skip }: Options) {
  const ref = React.createRef<React.ComponentRef<typeof FlatList>>();
  const moves: number[] = [];
  const requests: string[][] = [];
  let list: ReturnType<typeof create>;
  let height = 0;
  const initial: number[] = [];
  const width = wide ? 800 : 600;
  const tree = (rows: string[], request?: ScrollRequest, keys = data, following = follow) => (
    <FlatList ref={ref} rowIds={keys} renderedRowIds={rows} windowedRows={os !== 'windows'}
      initialScrollPosition={start ? 'start' : 'end'} nativeEndFollowing={os === 'macos'}
      onInitialScrollComplete={({ y }) => initial.push(y)} scrollToEndOnLayout={following} contentContainerStyle={padding} scrollRequest={request}
      onRenderRows={keys => skip?.(keys) ? skippedRowCallback : requests.push(keys)}>
      {rows.map(id => <Text key={id}>{id}</Text>)}
    </FlatList>
  );
  const native = () => list.root.findByProps({ nativeID: 'keel-history' }).props;
  const content = (h: number) => {
    height = h;
    native().onContentSizeChange(width, h);
  };
  const mount = () => act(async () => {
    list = create(tree(start ? data.slice(0, 8) : data.slice(-8), opening), { createNodeMock: () => ({
      scrollTo: ({ y }: { y: number }) => moves.push(y),
      // RCTScrollView infers the horizontal axis from the content width.
      scrollToEnd: () => moves.push(os === 'ios' && width > 600 ? 0 : Math.max(0, height - 450)),
    }) });
  });
  const layout = (h: number) => act(async () => {
    native().onLayout({ nativeEvent: { layout: { width: 600, height: 450 } } });
    content(h);
  });
  const update = (...args: Parameters<typeof tree>) =>
    act(async () => { list.update(tree(...args)); });
  const measure = (heights: Record<string, number> = {}) => act(async () => {
    const cells = list.root.findAll(n => typeof n.type === 'string' && n.props.nativeID === 'keel-history-row');
    for (const cell of cells) {
      const id = cell.findByType(Text).props.children;
      cell.props.onLayout({ nativeEvent: { layout: { height: heights[id] ?? 180 } } });
    }
  });
  const close = () => act(async () => { list?.unmount(); });
  return { ref, moves, initial, requests, mount, layout, native, content, update, measure, close };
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

async function moveReader(list: ReturnType<typeof renderList>, y: number, height = 18000) {
  await act(async () => list.native().onScroll({ nativeEvent: {
    contentOffset: { x: 0, y }, contentSize: { width: 600, height },
    layoutMeasurement: { width: 600, height: 450 },
  } }));
}

test.each(platforms)('%s keeps the new window if the content shrinks in the frame of a jump', os =>
  check({ os }, 18000, async (list, flush) => {
    list.ref.current!.scrollToIndex({ index: 50, animated: false });
    await flush();
    await list.update(list.requests.at(-1)!);
    await list.measure({ '49': 100 });
    await act(async () => list.content(17920));
    await flush();
    expect(list.moves).toEqual([17550, 8920]);
    expect(list.requests.at(-1)).toContain('50');
  })
);

test.each(platforms)('%s waits for fresh measurements after an evicted row returns', os =>
  check({ os }, 18000, async (list, flush) => {
    const visit = () => list.ref.current!.scrollToIndex({ index: 50, viewPosition: 0.5, animated: false });
    visit();
    await flush();
    await list.update(list.requests.at(-1)!);
    await list.measure();
    await flush();
    await moveReader(list, 8865);
    await flush();
    await moveReader(list, 3600);
    await flush();
    await list.update(list.requests.at(-1)!);
    await list.measure();
    await flush();
    expect(list.requests.at(-1)).not.toContain('50');
    visit();
    await flush();
    await list.update(list.requests.at(-1)!);
    await flush();
    expect(list.moves).toEqual([17550, 8865]);
    await list.measure({ '49': 1000 });
    await act(async () => list.content(18820));
    await flush();
    expect(list.moves).toEqual([17550, 8865, 9685]);
  })
);

test.each(platforms)('%s does not override a reader who scrolls during a delayed jump', os =>
  check({ os }, 18000, async (list, flush) => {
    list.ref.current!.scrollToIndex({ index: 50, animated: false });
    await flush();
    const obsolete = list.requests.at(-1)!;
    if (os === 'ios' || os === 'android') await act(async () => list.native().onScrollBeginDrag());
    await moveReader(list, 7200);
    await flush();
    await list.update(obsolete);
    await list.measure();
    await flush();
    expect(list.moves).toEqual([17550]);
    expect(list.requests.at(-1)).toContain('40');
  })
);

test.each(platforms)('%s reissues an undelivered jump when the live bridge commits', os => {
  let retired = false;
  return check({ os, skip: () => retired }, 18000, async (list, flush) => {
    retired = true;
    list.ref.current!.scrollToIndex({ index: 50, animated: false });
    await flush();
    retired = false;
    await list.update(ids.slice(-8));
    await flush();
    const sent = list.requests.at(-1)!;
    expect(sent).toContain('50');
    await list.update(sent);
    await list.measure();
    await flush();
    expect(list.moves).toEqual([17550, 9000]);
  });
});

test.each(['macos', 'windows'] as const)('%s keeps a jump when native layout moves the previous viewport', os =>
  check({ os }, 18000, async (list, flush) => {
    await moveReader(list, 17550);
    await flush();
    list.ref.current!.scrollToIndex({ index: 50, animated: false });
    await flush();
    await list.update(list.requests.at(-1)!);
    await list.measure({ '49': 380 });
    await act(async () => list.content(18200));
    await moveReader(list, 17750, 18200);
    await flush();
    expect(list.moves).toEqual([17550, 9200]);
  })
);

test.each(platforms)('%s lets input interrupt a queued return before the next frame', os =>
  check({ os }, 18000, async (list, flush) => {
    await moveReader(list, 3600);
    await flush();
    const page = list.requests.at(-1)!;
    await list.update(page, { id: 1, target: 'end' });
    if (os === 'ios' || os === 'android') await act(async () => list.native().onScrollBeginDrag());
    await moveReader(list, 1800);
    await flush();
    await list.update(ids.slice(-8), { id: 1, target: 'end' });
    await list.measure();
    await flush();
    expect(list.moves).toEqual([17550]);
    expect(list.requests.at(-1)).toContain('10');
  })
);

test.each(['macos', 'windows'] as const)('%s ignores the last command acknowledgement during a newer jump', os =>
  check({ os }, 18000, async (list, flush) => {
    await moveReader(list, 17550);
    list.ref.current!.scrollToIndex({ index: 50, animated: false });
    await flush();
    await list.update(list.requests.at(-1)!);
    await list.measure();
    await flush();
    expect(list.moves).toEqual([17550, 9000]);
    list.ref.current!.scrollToIndex({ index: 70, animated: false });
    await flush();
    const requested = list.requests.at(-1)!;
    await moveReader(list, 9000);
    await flush();
    await list.update(requested);
    await list.measure();
    await flush();
    expect(list.moves).toEqual([17550, 9000, 12600]);
  })
);

test.each([
  { lastHeight: 50, visible: ['96', '97', '98', '99'] },
  { lastHeight: 1400, visible: ['98', '99'] },
])('the first visible commit uses the measured tail ($lastHeight points)', async ({ lastHeight, visible }) => {
  const frames = animationFrames();
  const list = renderList({ os: 'ios' });
  try {
    await list.mount();
    await list.measure({ '98': 50, '99': lastHeight });
    await list.layout(98 * 180 + 50 + lastHeight);
    const before = list.native().children.filter(child => child.props.nativeID === 'keel-history-row');
    expect(before.map(cell => cell.props.children.props.children)).toEqual(visible);
    await act(async () => frames.flush());
    expect(list.moves).toHaveLength(1);
    const cells = list.native().children.filter(child => child.props.nativeID === 'keel-history-row');
    expect(cells.map(cell => cell.props.children.props.children)).toEqual(visible);
  } finally {
    await list.close();
    frames.restore();
  }
});

test.each(platforms)('%s keeps live row layouts when only the outer width changes', os =>
  check({ os, padding: { width: 600 } }, 18000, async (list, flush) => {
    await list.measure();
    await act(async () => {
      list.native().onLayout({ nativeEvent: { layout: { width: 750, height: 450 } } });
      list.content(18000);
    });
    await flush();
    list.ref.current!.scrollToIndex({ index: 97, animated: false });
    await flush();
    await list.update(list.requests.at(-1)!);
    await flush();
    expect(list.moves).toEqual([17550, 17460]);
  })
);

test.each(platforms)('%s retains the reader in every request when an append requests the end', os =>
  check({ os }, 18000, async (list, flush) => {
    await moveReader(list, 3600);
    await flush();
    const page = list.requests.at(-1)!;
    await list.update(page);
    await list.measure();
    await flush();
    const before = list.requests.length;
    const keys = [...ids, '100'];
    const req = { id: 1, target: 'end' } as const;
    await list.update(page, req, keys, true);
    await act(async () => list.content(18180));
    await flush();
    const sent = list.requests.slice(before);
    expect(sent.length).toBeGreaterThan(0);
    for (const rows of sent) {
      expect(rows).toContain('20');
      expect(rows).toContain('22');
      expect(rows).toContain('100');
      expect(rows).not.toContain('55');
    }
    expect(list.moves).toEqual([17550]);
    await list.update(sent.at(-1)!, req, keys, true);
    await list.measure();
    await flush();
    expect(list.moves).toEqual([17550, 17730]);
  })
);

test.each(platforms)('%s keeps the animated destination during delayed intermediate commits', os =>
  check({ os }, 18000, async (list, flush) => {
    list.ref.current!.scrollToIndex({ index: 20, animated: true });
    await flush();
    await list.update(list.requests.at(-1)!);
    await list.measure();
    await flush();
    expect(list.moves).toEqual([17550, 3600]);
    const before = list.requests.length;
    for (const y of [14400, 9900, 7200]) {
      await moveReader(list, y);
      // A previous command can finish after this animation has already begun.
      await act(async () => list.native().onMomentumScrollEnd({ nativeEvent: {
        contentOffset: { x: 0, y }, contentSize: { height: 18000 }, layoutMeasurement: { height: 450 },
      } }));
      await flush();
      const requested = list.requests.at(-1)!;
      await list.update(requested);
      await flush();
    }
    const transit = list.requests.slice(before);
    expect(transit.some(keys => keys.includes('40'))).toBe(true);
    for (const keys of transit) {
      expect(keys).toContain('20');
      expect(keys).toContain('22');
      expect(keys.length).toBeLessThan(45);
    }
    await moveReader(list, 3600);
    await flush();
    await moveReader(list, 14400);
    await flush();
    expect(list.requests.at(-1)).not.toContain('20');
    expect(list.moves).toEqual([17550, 3600]);
  })
);

test.each(['macos', 'windows'] as const)('%s wheel input beats an end request while streaming', os =>
  check({ os }, 18000, async (list, flush) => {
    await moveReader(list, 3600);
    await flush();
    const req = { id: 1, target: 'end' } as const;
    await list.update(list.requests.at(-1)!, req);
    await flush();
    const late = list.requests.at(-1)!;
    await act(async () => list.content(18100));
    await moveReader(list, 3200, 18100);
    await list.update(late, req);
    await list.measure();
    await flush();
    expect(list.moves).toEqual([17550]);
    expect(list.requests.at(-1)).toContain('17');
  })
);

test.each(['ios', 'android', 'macos'] as const)('%s hands initial positioning to a drag without a reset', os => {
  const opening = { id: 1, target: 9000 };
  return check({ os, start: true, opening }, 18000, async (list, flush) => {
    const late = list.requests.at(-1)!;
    expect(late).toContain('50');
    await act(async () => list.native().onScrollBeginDrag());
    await moveReader(list, 280);
    await flush();
    await list.update(late, opening);
    await list.measure();
    await flush();
    expect(list.moves).toEqual([]);
    expect(list.initial).toEqual([280]);
    expect(list.requests.at(-1)).toContain('1');
  });
});

test.each(platforms)('%s preserves measurements of mounted rows across a real content resize', os =>
  check({ os }, 18000, async (list, flush) => {
    await list.measure();
    await act(async () => {
      list.native().onLayout({ nativeEvent: { layout: { width: 750, height: 450 } } });
      list.native().onContentSizeChange(750, 18000);
    });
    await flush();
    list.ref.current!.scrollToIndex({ index: 97, animated: false });
    await flush();
    expect(list.moves).toEqual([17550, 17460]);
  })
);

test.each(platforms)('%s releases the destination on drag without waiting for animation completion', os =>
  check({ os }, 18000, async (list, flush) => {
    list.ref.current!.scrollToIndex({ index: 20, animated: true });
    await flush();
    await list.update(list.requests.at(-1)!);
    await list.measure();
    await flush();
    await moveReader(list, 9000);
    await flush();
    expect(list.requests.at(-1)).toContain('20');
    await act(async () => list.native().onScrollBeginDrag());
    await flush();
    expect(list.requests.at(-1)).toContain('50');
    expect(list.requests.at(-1)).not.toContain('20');
    expect(list.moves).toEqual([17550, 3600]);
  })
);

test.each(['ios', 'android', 'macos'] as const)('%s accepts the first drag once even if the frame callback is already queued', os =>
  check({ os, start: true, opening: { id: 1, target: 9000 } }, 18000, async (list, flush) => {
    await act(async () => {
      list.native().onScrollBeginDrag();
      for (const y of [280, 320]) list.native().onScroll({ nativeEvent: {
        contentOffset: { x: 0, y }, contentSize: { height: 18000, width: 600 },
        layoutMeasurement: { height: 450, width: 600 },
      } });
    });
    await flush();
    expect(list.moves).toEqual([]);
    expect(list.initial).toEqual([280]);
  })
);

test.each(['ios', 'android'] as const)('%s respects a drag ending before the first scroll sample', os =>
  check({ os, start: true, follow: true, opening: { id: 1, target: 9000 } }, 18000, async (list, flush) => {
    await act(async () => {
      list.native().onScrollBeginDrag();
      list.native().onScrollEndDrag({ nativeEvent: {
        contentOffset: { y: 280 }, contentSize: { height: 18000 }, layoutMeasurement: { height: 450 },
      } });
    });
    await flush();
    await act(async () => list.content(18100));
    await flush();
    expect(list.moves).toEqual([]);
    expect(list.initial).toEqual([280]);
  })
);

async function jumpToTwenty(list: ReturnType<typeof renderList>, flush: () => Promise<void>) {
  list.ref.current!.scrollToIndex({ index: 20, animated: true });
  await flush();
  await list.update(list.requests.at(-1)!);
  await list.measure();
  await flush();
  expect(list.moves).toEqual([17550, 3600]);
}

for (const os of ['macos', 'windows'] as const) {
  test.each([{steps: []}, {steps: [12000]}, {steps: [12000, 7000, 3600]}])(`${os} keeps the latest request through old animation samples $steps`, ({steps}) =>
    check({ os }, 18000, async (list, flush) => {
      await jumpToTwenty(list, flush);
      await moveReader(list, 15000);
      await flush();
      list.ref.current!.scrollToIndex({ index: 50, animated: false });
      await flush();
      const requested = list.requests.at(-1)!;
      expect(requested).toContain('50');
      for (const y of steps) {
        await moveReader(list, y);
        await flush();
      }
      await list.update(requested);
      await list.measure();
      await flush();
      expect(list.moves).toEqual([17550, 3600, 9000]);
    })
  );

  test(`${os} still accepts a reversal while the replacement is pending`, () =>
    check({ os }, 18000, async (list, flush) => {
      await jumpToTwenty(list, flush);
      await moveReader(list, 15000);
      await flush();
      list.ref.current!.scrollToIndex({ index: 50, animated: false });
      await flush();
      const requested = list.requests.at(-1)!;
      await moveReader(list, 15400);
      await flush();
      await list.update(requested);
      await list.measure();
      await flush();
      expect(list.moves).toEqual([17550, 3600]);
    })
  );
}

async function returnToTail(list: ReturnType<typeof renderList>, flush: () => Promise<void>) {
  await moveReader(list, 3600);
  await flush();
  await list.update(list.requests.at(-1)!, { id: 1, target: 'end', animated: true }, ids, true);
  await flush();
  await list.update(list.requests.at(-1)!, undefined, ids, true);
  await list.measure();
  await flush();
  expect(list.moves).toEqual([17550, 17550]);
  await moveReader(list, 9000);
  await flush();
}

for (const os of ['ios','android'] as const) {
  test.each(['scroll', 'momentum', 'both'])(`${os} rechecks a growing tail on %s`, signal =>
    check({ os }, 18000, async (list, flush) => {
      await returnToTail(list, flush);
      await act(async () => list.content(18200));
      await act(async () => list.content(18600));
      await flush();
      expect(list.moves).toHaveLength(2);
      if (signal !== 'momentum') await moveReader(list, 17550, 18600);
      if (signal !== 'scroll') await act(async () => list.native().onMomentumScrollEnd({nativeEvent:{
        contentOffset: {y:17550}, contentSize: {height:18600}, layoutMeasurement: {height:450}
      }}));
      await flush();
      await flush();
      expect(list.moves).toEqual([17550, 17550, 18150]);
    })
  );

  test(`${os} never resumes a disabled follow after an animation`, () =>
    check({ os }, 18000, async (list, flush) => {
      await returnToTail(list, flush);
      await list.update(list.requests.at(-1)!, undefined, ids, false);
      await act(async () => list.content(18600));
      await moveReader(list, 17550, 18600);
      await flush();
      expect(list.moves).toEqual([17550, 17550]);
    })
  );
}

for (const os of ['ios', 'android'] as const) {
  test(`${os} coalesces repeated tail arrival samples with the latest growth`, () =>
    check({ os }, 18000, async (list, flush) => {
      await returnToTail(list, flush);
      await act(async () => list.content(18600));
      await moveReader(list, 17550, 18600);
      await moveReader(list, 17550, 18600);
      await flush();
      expect(list.moves).toEqual([17550, 17550, 18150]);
    })
  );

  test(`${os} drag takes priority over a queued correction for new content`, () =>
    check({ os }, 18000, async (list, flush) => {
      await returnToTail(list, flush);
      await act(async () => list.content(18600));
      await moveReader(list, 17550, 18600);
      await act(async () => list.native().onScrollBeginDrag());
      await flush();
      expect(list.moves).toEqual([17550, 17550]);
    })
  );
}

for (const os of ['macos', 'windows'] as const) {
  test(`${os} keeps the replacement after its command but before native acknowledgement`, () =>
    check({ os }, 18000, async (list, flush) => {
      await jumpToTwenty(list, flush);
      await moveReader(list, 7500);
      await flush();
      list.ref.current!.scrollToIndex({ index: 50, animated: true });
      await flush();
      await list.update(list.requests.at(-1)!);
      await list.measure();
      await flush();
      expect(list.moves.at(-1)).toBe(9000);
      await moveReader(list, 5300);
      await flush();
      await moveReader(list, 4200);
      await flush();
      expect(list.requests.at(-1)).toContain('50');
      await moveReader(list, 9000);
      await flush();
      await moveReader(list, 13000);
      await flush();
      expect(list.requests.at(-1)).not.toContain('50');
    })
  );

  test(`${os} an older momentum end does not cancel a pending replacement`, () =>
    check({ os }, 18000, async (list, flush) => {
      await jumpToTwenty(list, flush);
      list.ref.current!.scrollToIndex({ index: 50, animated: false });
      await flush();
      const requested = list.requests.at(-1)!;
      await act(async () => list.native().onMomentumScrollEnd({nativeEvent:{
        contentOffset:{y:3600}, contentSize:{height:18000}, layoutMeasurement:{height:450}
      }}));
      await flush();
      await list.update(requested);
      await list.measure();
      await flush();
      expect(list.moves.at(-1)).toBe(9000);
    })
  );
}

test.each(['macos','windows'] as const)('%s keeps the next destination through overlapping animation paths', os =>
  check({ os }, 18000, async (list, flush) => {
    await jumpToTwenty(list, flush);
    await moveReader(list, 15000);
    await flush();
    list.ref.current!.scrollToIndex({ index: 50, animated: true });
    await flush();
    await list.update(list.requests.at(-1)!);
    await list.measure();
    await flush();
    expect(list.moves.at(-1)).toBe(9000);
    // 12000 is on both paths. The following two samples only fit the old one.
    for (const offset of [12000, 5400, 3600]) {
      await moveReader(list, offset);
      await flush();
      const live = list.requests.at(-1)!;
      expect(live).toContain('20');
      expect(live).toContain('50');
      expect(live).not.toContain('35');
    }
    await moveReader(list, 9000);
    await flush();
    expect(list.requests.at(-1)).not.toContain('20');
    await moveReader(list, 15000);
    await flush();
    expect(list.requests.at(-1)).not.toContain('50');
  })
);

test.each(['ios','android'] as const)('%s lets a new request win over an arriving tail', os =>
  check({ os }, 18000, async (list, flush) => {
    await returnToTail(list, flush);
    await act(async () => list.content(18600));
    await moveReader(list, 17550, 18600);
    await list.update(list.requests.at(-1)!, { id: 2, target: 3600 }, ids, true);
    await flush();
    await list.update(list.requests.at(-1)!, { id: 2, target: 3600 }, ids, true);
    await list.measure();
    await flush();
    expect(list.moves).toEqual([17550, 17550, 3600]);
  })
);

test.each(['ios', 'android'] as const)('%s keeps following through a late duplicate of the old tail', os =>
  check({ os }, 18000, async (list, flush) => {
    await returnToTail(list, flush);
    await act(async () => list.content(18600));
    await moveReader(list, 17550, 18600);
    await flush();
    expect(list.moves.at(-1)).toBe(18150);
    await moveReader(list, 17550, 18600);
    await act(async () => list.content(18900));
    await flush();
    expect(list.moves).toEqual([17550, 17550, 18150, 18450]);
  })
);
