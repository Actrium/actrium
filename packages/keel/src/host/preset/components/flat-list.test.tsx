import { afterAll, expect, mock, test } from 'bun:test';
import React from 'react';
import { Platform, Text } from 'react-native';
import { act, create } from 'react-test-renderer';
import type { ScrollRequest } from '../../../shared/style-types';
import { Receiver } from '../../receiver';
import { ComponentRegistry } from '../../registry';

const nativeComponents = { ...await import('react-native') };
const nativeListTag = 'FlatList' as unknown as typeof nativeComponents.FlatList;
let mountedIndexes: number[] = [];
mock.module('react-native', () => ({
  ...nativeComponents,
  FlatList: React.forwardRef<unknown, React.ComponentProps<typeof nativeComponents.FlatList>>((props, ref) => {
    const { CellRendererComponent: Cell, data, renderItem } = props;
    const children = Cell && data && mountedIndexes.map((index) => (
      <Cell key={index} cellKey={String(index)} item={data[index]} index={index} style={undefined}>
        {renderItem?.({ item: data[index], index, separators: { highlight() {}, unhighlight() {}, updateProps() {} } })}
      </Cell>
    ));
    return React.createElement('FlatList', { ...props, ref }, children);
  }),
}));
const { FlatList } = await import('./flat-list');

afterAll(() => {
  mock.module('react-native', () => nativeComponents);
});

function animationFrames() {
  const { requestAnimationFrame, cancelAnimationFrame } = globalThis;
  const callbacks = new Map<number, FrameRequestCallback>();
  let nextId = 0;
  globalThis.requestAnimationFrame = (callback) => {
    callbacks.set(++nextId, callback);
    return nextId;
  };
  globalThis.cancelAnimationFrame = (id) => { callbacks.delete(id); };
  return {
    flush() {
      const pending = [...callbacks.values()];
      callbacks.clear();
      for (const callback of pending) callback(0);
    },
    restore() {
      Object.assign(globalThis, { requestAnimationFrame, cancelAnimationFrame });
    },
  };
}

test('renders Guest children by row ID and requests only mounted native cells', async () => {
  const requested: string[][] = [];
  let list: ReturnType<typeof create> | undefined;
  let cell: ReturnType<typeof create> | undefined;
  const tree = (renderedRowIds: string[], children: React.ReactNode) => (
    <FlatList rowIds={['older', 'middle', 'latest']} renderedRowIds={renderedRowIds}
      onRenderRows={(ids) => requested.push(ids)}>
      {children}
    </FlatList>
  );
  try {
    await act(async () => { list = create(tree(['latest'], <Text>Latest</Text>)); });
    const native = () => list!.root.findByType(nativeListTag);
    const renderRow = (id: string, index: number) => native().props.renderItem({ item: id, index });
    expect(native().props.data).toEqual(['older', 'middle', 'latest']);
    await act(async () => { cell = create(renderRow('middle', 1)); });
    expect(requested).toEqual([['middle']]);
    expect(cell!.root.findAllByType(Text)).toHaveLength(0);

    await act(async () => {
      list!.update(tree(['latest', 'middle'], [<Text key="latest">Latest</Text>, <Text key="middle">Middle</Text>]));
    });
    await act(async () => { cell!.update(renderRow('middle', 1)); });
    expect(cell!.root.findByType(Text).props.children).toBe('Middle');

    await act(async () => { cell!.update(renderRow('older', 0)); });
    expect(requested.at(-1)).toEqual(['older']);
    expect(cell!.root.findAllByType(Text)).toHaveLength(0);
  } finally {
    await act(async () => { cell?.unmount(); list?.unmount(); });
  }
});

test('does not associate a child with the wrong row while a Guest snapshot is incomplete', async () => {
  let list: ReturnType<typeof create> | undefined;
  let cell: ReturnType<typeof create> | undefined;
  const tree = (renderedRowIds: string[]) => (
    <FlatList rowIds={['older', 'latest']} renderedRowIds={renderedRowIds} onRenderRows={() => {}}>
      <Text>Latest</Text>
    </FlatList>
  );
  try {
    await act(async () => { list = create(tree(['older', 'latest'])); });
    const renderRow = (item: string, index: number) =>
      list!.root.findByType(nativeListTag).props.renderItem({ item, index });
    await act(async () => { cell = create(renderRow('older', 0)); });
    expect(cell!.root.findAllByType(Text)).toHaveLength(0);
    await act(async () => { list!.update(tree(['latest'])); });
    await act(async () => { cell!.update(renderRow('latest', 1)); });
    expect(cell!.root.findByType(Text).props.children).toBe('Latest');
  } finally {
    await act(async () => { cell?.unmount(); list?.unmount(); });
  }
});

test.each([
  ['windows', 'start'],
  ['ios', 'end'],
  ['android', 'end'],
] as const)('keeps regular virtual lists on the native FlatList (%s, %s)', async (os, position) => {
  const original = Platform.OS;
  let list: ReturnType<typeof create> | undefined;
  try {
    Object.assign(Platform, { OS: os });
    await act(async () => {
      list = create(<FlatList rowIds={['first', 'last']} renderedRowIds={[]} onRenderRows={() => {}}
        initialScrollPosition={position} />);
    });
    const native = list!.root.findByType(nativeListTag);
    expect(native.props.nativeID).toBeUndefined();
    expect(native.props.windowSize).toBe(7);
    expect(native.props.initialNumToRender).toBe(12);
  } finally {
    Object.assign(Platform, { OS: original });
    await act(async () => list?.unmount());
  }
});

test('opens a long list at its measured end and follows subsequent layout only while enabled', async () => {
  const frames = animationFrames();
  const rowIds = Array.from({ length: 80 }, (_, index) => String(index));
  const offsets: number[] = [];
  const initialized: number[] = [];
  let list: ReturnType<typeof create> | undefined;
  const native = () => list!.root.findByType(nativeListTag);
  const tree = (ready: boolean, following = true) => (
    <FlatList rowIds={rowIds} renderedRowIds={ready ? ['79'] : []} onRenderRows={() => {}}
      initialScrollPosition="end" initialNumToRender={12} scrollToEndOnLayout={following}
      onInitialScrollComplete={({ y }) => initialized.push(y)}>
      {ready && <Text>Latest</Text>}
    </FlatList>
  );
  try {
    await act(async () => { list = create(tree(false), { createNodeMock: () => ({
      scrollToOffset: ({ offset }: { offset: number }) => offsets.push(offset),
    }) }); });
    expect(native().props.initialScrollIndex).toBe(68);
    await act(async () => {
      native().props.onLayout({ nativeEvent: { layout: { width: 600, height: 300 } } });
      native().props.onContentSizeChange(600, 1000);
      frames.flush();
    });
    expect(native().props.pointerEvents).toBe('none');
    expect(offsets).toEqual([]);
    await act(async () => { list!.update(tree(true)); });
    await act(async () => {
      native().props.onContentSizeChange(600, 1100);
      frames.flush();
    });
    expect(native().props.pointerEvents).toBeUndefined();
    expect(initialized).toEqual([800]);
    await act(async () => {
      native().props.onContentSizeChange(600, 1250);
      frames.flush();
    });
    await act(async () => { list!.update(tree(true, false)); });
    await act(async () => {
      native().props.onContentSizeChange(600, 1300);
      frames.flush();
    });
    expect(offsets).toEqual([800, 950]);
  } finally {
    await act(async () => { list?.unmount(); });
    frames.restore();
  }
});

test('user scrolling up wins over a queued layout scroll before Guest props catch up', async () => {
  const frames = animationFrames();
  const offsets: number[] = [];
  let list: ReturnType<typeof create> | undefined;
  const native = () => list!.root.findByType(nativeListTag);
  const scroll = (y: number, height: number) => native().props.onScroll({ nativeEvent: {
    contentOffset: { x: 0, y }, contentSize: { width: 600, height },
    layoutMeasurement: { width: 600, height: 300 },
  } });
  try {
    await act(async () => {
      list = create(<FlatList rowIds={['latest']} renderedRowIds={['latest']} onRenderRows={() => {}}
        scrollToEndOnLayout><Text>Latest</Text></FlatList>, {
        createNodeMock: () => ({ scrollToOffset: ({ offset }: { offset: number }) => offsets.push(offset) }),
      });
    });
    await act(async () => {
      native().props.onLayout({ nativeEvent: { layout: { width: 600, height: 300 } } });
      native().props.onContentSizeChange(600, 1000);
      frames.flush();
      scroll(700, 1000);
    });
    await act(async () => {
      native().props.onContentSizeChange(600, 1100);
      scroll(620, 1100);
      frames.flush();
    });
    expect(offsets).toEqual([700]);
    await act(async () => {
      scroll(775, 1100);
      native().props.onContentSizeChange(600, 1200);
      frames.flush();
    });
    expect(offsets).toEqual([700, 900]);
  } finally {
    await act(async () => { list?.unmount(); });
    frames.restore();
  }
});

test('an explicit end request reopens the tail when the reader is far from an unmounted last row', async () => {
  const frames = animationFrames();
  const rowIds = Array.from({ length: 80 }, (_, index) => String(index));
  const offsets: number[] = [];
  const observed: number[] = [];
  let list: ReturnType<typeof create> | undefined;
  const native = () => list!.root.findByType(nativeListTag);
  const tree = (scrollRequest?: ScrollRequest) => (
    <FlatList rowIds={rowIds} renderedRowIds={['79']} onRenderRows={() => {}}
      scrollRequest={scrollRequest} onScroll={({ nativeEvent }) => observed.push(nativeEvent.contentOffset.y)}>
      <Text>Latest</Text>
    </FlatList>
  );
  const layout = (height: number) => {
    native().props.onLayout({ nativeEvent: { layout: { width: 600, height: 300 } } });
    native().props.onContentSizeChange(600, height);
    frames.flush();
  };
  const scroll = (y: number) => native().props.onScroll({ nativeEvent: {
    contentOffset: { x: 0, y }, contentSize: { width: 600, height: 1600 },
    layoutMeasurement: { width: 600, height: 300 },
  } });
  try {
    await act(async () => {
      list = create(tree(), {
        createNodeMock: () => ({ scrollToOffset: ({ offset }: { offset: number }) => offsets.push(offset) }),
      });
    });
    await act(async () => { layout(1600); scroll(100); });
    await act(async () => { list!.update(tree({ id: 1, target: 'end' })); });
    expect(native().props.initialScrollIndex).toBe(68);
    expect(native().props.pointerEvents).toBe('none');
    await act(async () => { scroll(1000); layout(1900); });
    expect(observed).toEqual([100]);
    expect(offsets).toEqual([1600]);
    expect(native().props.pointerEvents).toBeUndefined();
  } finally {
    await act(async () => { list?.unmount(); });
    frames.restore();
  }
});

test('follows growing tail cells before the list content size callback arrives', async () => {
  const frames = animationFrames();
  const nativeEnds: number[] = [];
  let nativeEnd = 700;
  let list: ReturnType<typeof create> | undefined;
  const native = () => list!.root.findByType(nativeListTag);
  const tree = (following: boolean) => (
    <FlatList rowIds={['older', 'latest']} renderedRowIds={['older', 'latest']}
      onRenderRows={() => {}} scrollToEndOnLayout={following}>
      <Text>Older</Text><Text>Latest</Text>
    </FlatList>
  );
  try {
    mountedIndexes = [1];
    await act(async () => {
      list = create(tree(true), { createNodeMock: () => ({
        getScrollResponder: () => ({ scrollToEnd: () => nativeEnds.push(nativeEnd) }),
        scrollToOffset: () => {},
      }) });
    });
    const tail = () => list!.root.findAll((view) => view.props.collapsable === false && view.props.onLayout)[0]!;
    await act(async () => {
      native().props.onLayout({ nativeEvent: { layout: { width: 600, height: 300 } } });
      native().props.onContentSizeChange(600, 1000);
      frames.flush();
      nativeEnd = 780;
      tail().props.onLayout({ nativeEvent: { layout: { x: 0, y: 720, width: 600, height: 360 } } });
      frames.flush();
      nativeEnd = 860;
      tail().props.onLayout({ nativeEvent: { layout: { x: 0, y: 720, width: 600, height: 440 } } });
      frames.flush();
    });
    await act(async () => { list!.update(tree(false)); });
    await act(async () => {
      nativeEnd = 940;
      tail().props.onLayout({ nativeEvent: { layout: { x: 0, y: 720, width: 600, height: 520 } } });
      frames.flush();
    });
    expect(nativeEnds).toEqual([700, 780, 860]);
  } finally {
    await act(async () => { list?.unmount(); });
    mountedIndexes = [];
    frames.restore();
  }
});

test('passes follow state to the native view without queuing repeated JS scrolls', async () => {
  const frames = animationFrames();
  const offsets: number[] = [];
  let list: ReturnType<typeof create> | undefined;
  const native = () => list!.root.findByType(nativeListTag);
  const tree = (following: boolean) => (
    <FlatList rowIds={['latest']} renderedRowIds={['latest']} onRenderRows={() => {}}
      nativeEndFollowing scrollToEndOnLayout={following}><Text>Latest</Text></FlatList>
  );
  try {
    await act(async () => {
      list = create(tree(true), { createNodeMock: () => ({
        scrollToOffset: ({ offset }: { offset: number }) => offsets.push(offset),
      }) });
    });
    expect(native().props.actriumScrollToEndOnLayout).toBe(true);
    await act(async () => {
      native().props.onLayout({ nativeEvent: { layout: { width: 600, height: 300 } } });
      native().props.onContentSizeChange(600, 1100);
      frames.flush();
    });
    expect(offsets).toEqual([]);
    await act(async () => { list!.update(tree(false)); });
    expect(native().props.actriumScrollToEndOnLayout).toBe(false);
  } finally {
    await act(async () => { list?.unmount(); });
    frames.restore();
  }
});

test('an explicit end request targets the vertical axis even when content is wider than the viewport', async () => {
  const frames = animationFrames();
  const offsets: number[] = [];
  const nativeScrollToEnd = mock(() => {});
  let list: ReturnType<typeof create> | undefined;
  const tree = (scrollRequest?: ScrollRequest) => (
    <FlatList rowIds={['latest']} renderedRowIds={['latest']} onRenderRows={() => {}}
      nativeEndFollowing scrollRequest={scrollRequest}><Text>Latest</Text></FlatList>
  );
  try {
    await act(async () => {
      list = create(tree(), { createNodeMock: () => ({
        getScrollResponder: () => ({ scrollToEnd: nativeScrollToEnd }),
        scrollToOffset: ({ offset }: { offset: number }) => offsets.push(offset),
      }) });
    });
    await act(async () => {
      const native = list!.root.findByType(nativeListTag);
      native.props.onLayout({ nativeEvent: { layout: { width: 600, height: 300 } } });
      native.props.onContentSizeChange(1100, 1000);
      native.props.onScroll({ nativeEvent: {
        contentOffset: { x: 0, y: 680 }, contentSize: { width: 1100, height: 1000 },
        layoutMeasurement: { width: 600, height: 300 },
      } });
      frames.flush();
    });
    await act(async () => { list!.update(tree({ id: 1, target: 'end' })); });
    expect(offsets).toEqual([700]);
    expect(nativeScrollToEnd).not.toHaveBeenCalled();
  } finally {
    await act(async () => { list?.unmount(); });
    frames.restore();
  }
});

const appended = ['old', 'question', 'reply'];
const endRequest = { id: 1, target: 'end' } as const;

async function withNativeConversation(run: (controls: {
  update: (request?: ScrollRequest, following?: boolean) => Promise<void>;
  scroll: (y: number, height?: number) => void;
  resize: (height: number) => void;
  offsets: number[];
}) => Promise<void>) {
  const offsets: number[] = [];
  let list: ReturnType<typeof create> | undefined;
  const native = () => list!.root.findByType(nativeListTag);
  const tree = (ids: string[], scrollRequest?: ScrollRequest, following = true) => (
    <FlatList rowIds={ids} renderedRowIds={ids} onRenderRows={() => {}}
      nativeEndFollowing scrollToEndOnLayout={following} scrollRequest={scrollRequest}>
      {ids.map((id) => <Text key={id}>{id}</Text>)}
    </FlatList>
  );
  const update = async (request?: ScrollRequest, following = true) => {
    await act(async () => { list!.update(tree(appended, request, following)); });
  };
  const resize = (height: number) => native().props.onContentSizeChange(600, height);
  const scroll = (y: number, height = 1000) => native().props.onScroll({ nativeEvent: {
    contentOffset: { x: 0, y }, contentSize: { width: 600, height },
    layoutMeasurement: { width: 600, height: 300 },
  } });
  try {
    await act(async () => {
      list = create(tree(['old']), { createNodeMock: () => ({
        scrollToOffset: ({ offset }: { offset: number }) => offsets.push(offset),
      }) });
    });
    await act(async () => {
      native().props.onLayout({ nativeEvent: { layout: { width: 600, height: 300 } } });
      resize(1000);
      scroll(700);
    });
    await run({ update, scroll, resize, offsets });
  } finally {
    await act(async () => { list?.unmount(); });
  }
}

test('native end request ignores repeated measurements until the appended rows change height', async () => {
  await withNativeConversation(async ({ update, resize, offsets }) => {
    await update(endRequest);
    resize(1000);
    expect(offsets).toEqual([]);
    resize(1160);
    resize(1220);
    expect(offsets).toEqual([860]);
  });
});

test('an unchanged measurement before the request does not mark the new tail as measured', async () => {
  await withNativeConversation(async ({ update, resize, offsets }) => {
    await update();
    resize(1000);
    await update(endRequest);
    expect(offsets).toEqual([]);
    resize(1160);
    expect(offsets).toEqual([860]);
  });
});

test('native scrolling ahead of content layout never jumps back to the old end', async () => {
  await withNativeConversation(async ({ update, scroll, resize, offsets }) => {
    scroll(860, 1160);
    await update(endRequest);
    expect(offsets).toEqual([]);
    resize(1160);
    expect(offsets).toEqual([860]);
  });
});

test('a shorter replacement also completes a native end request', async () => {
  await withNativeConversation(async ({ update, resize, offsets }) => {
    await update(endRequest);
    resize(900);
    resize(1100);
    expect(offsets).toEqual([600]);
  });
});

test.each(['scroll away', 'disable following', 'replace request'])('cancel pending native end on %s', async (action) => {
  await withNativeConversation(async ({ update, scroll, resize, offsets }) => {
    await update(endRequest);
    if (action === 'scroll away') scroll(600);
    if (action === 'disable following') await update(endRequest, false);
    if (action === 'replace request') await update({ id: 2, target: 120 });
    resize(1160);
    expect(offsets).toEqual(action === 'replace request' ? [120] : []);
  });
});

test('prepares adjacent exchanges for distant history windows without requesting the gap', async () => {
  const frames = animationFrames();
  const ids = Array.from({ length: 1000 }, (_, i) => String(i));
  const requests: string[][] = [];
  let list: ReturnType<typeof create> | undefined;
  const tree = (history = ids) => (
    <FlatList rowIds={history} renderedRowIds={[]} initialScrollPosition="end"
      onRenderRows={(rows) => requests.push(rows)} />
  );
  try {
    mountedIndexes = [0, 500, 501, 999];
    await act(async () => { list = create(tree()); });
    expect(requests.at(-1)).toEqual(['0', '1', '2', '498', '499', '500', '501', '502', '503', '997', '998', '999']);
    mountedIndexes = [501];
    await act(async () => { list!.update(tree()); });
    expect(requests.at(-1)).toEqual(['499', '500', '501', '502', '503']);
    await act(async () => { list!.update(tree()); });
    expect(requests).toHaveLength(2);
    const branch = ids.slice();
    branch[502] = 'replacement';
    await act(async () => { list!.update(tree(branch)); });
    expect(requests.at(-1)).toEqual(['499', '500', '501', 'replacement', '503']);
  } finally {
    await act(async () => { list?.unmount(); });
    mountedIndexes = [];
    frames.restore();
  }
});

test('a partial snapshot preserves matching rows without assigning new children by position', async () => {
  let list: ReturnType<typeof create> | undefined;
  const tree = (ids: string[], rendered: string[], text: string) => (
    <FlatList rowIds={ids} renderedRowIds={rendered} onRenderRows={() => {}}>
      <Text>{text}</Text>
    </FlatList>
  );
  try {
    mountedIndexes = [0, 1];
    await act(async () => { list = create(tree(['a', 'b'], ['b'], 'B')); });
    await act(async () => { list!.update(tree(['a', 'b'], ['a', 'b'], 'A')); });
    const texts = () => list!.root.findAllByType(Text).map(node => node.props.children);
    expect(texts()).toEqual(['B']);
    await act(async () => { list!.update(tree(['a', 'c'], ['a', 'c'], 'C')); });
    expect(texts()).toEqual([]);
    await act(async () => { list!.update(tree(['a', 'c'], ['c'], 'C')); });
    expect(texts()).toEqual(['C']);
  } finally {
    await act(async () => { list?.unmount(); });
    mountedIndexes = [];
  }
});

test('uses measured heights until width changes and only anchors history while reading', async () => {
  const frames = animationFrames();
  let list: ReturnType<typeof create> | undefined;
  const native = () => list!.root.findByType(nativeListTag);
  const tree = (following: boolean) => (
    <FlatList rowIds={['a', 'b', 'c']} renderedRowIds={['a', 'c']} initialScrollPosition="end"
      scrollToEndOnLayout={following} onRenderRows={() => {}}>
      <Text>A</Text><Text>C</Text>
    </FlatList>
  );
  const layout = (width: number) => native().props.onLayout({ nativeEvent: { layout: { width, height: 300 } } });
  const estimate = (id: string) => native().props.renderItem({ item: id, index: 1 }).props.height;
  try {
    mountedIndexes = [0, 2];
    await act(async () => { list = create(tree(true), { createNodeMock: () => ({ scrollToOffset() {} }) }); });
    await act(async () => {
      layout(600);
      native().props.onContentSizeChange(600, 1000);
      frames.flush();
    });
    expect(native().props.maintainVisibleContentPosition).toBeUndefined();
    const cells = list!.root.findAll(node => typeof node.type === 'string' && node.props.collapsable === false && node.props.onLayout);
    const measure = (index: number, height: number) =>
      cells[index]!.props.onLayout({ nativeEvent: { layout: { x: 0, y: 0, width: 600, height } } });
    await act(async () => { measure(0, 100); measure(0, 200); measure(1, 600); });
    expect(estimate('a')).toBe(200);
    expect(estimate('b')).toBe(400);
    await act(async () => { list!.update(tree(false)); });
    expect(native().props.maintainVisibleContentPosition).toEqual({ minIndexForVisible: 0 });
    await act(async () => { layout(400); });
    expect(estimate('a')).toBe(84);
    await act(async () => { list!.update(tree(true)); });
    expect(native().props.maintainVisibleContentPosition).toBeUndefined();
  } finally {
    await act(async () => { list?.unmount(); });
    mountedIndexes = [];
    frames.restore();
  }
});

test('history cells are ready on the next scroll step in either direction', async () => {
  const frames = animationFrames();
  const ids = Array.from({ length: 1000 }, (_, i) => String(i));
  let requested: string[] = [];
  let list: ReturnType<typeof create> | undefined;
  const tree = (rendered: string[]) => (
    <FlatList rowIds={ids} renderedRowIds={rendered} initialScrollPosition="end"
      onRenderRows={(rows) => { requested = rows; }}>
      {rendered.map(id => <Text key={id}>{id}</Text>)}
    </FlatList>
  );
  try {
    mountedIndexes = [998, 999];
    await act(async () => { list = create(tree(ids.slice(-12))); });
    for (const start of [996, 994, 992, 994, 996, 998]) {
      const ready = requested;
      mountedIndexes = [start, start + 1];
      await act(async () => { list!.update(tree(ready)); });
      expect(list!.root.findAllByType(Text).map(node => node.props.children)).toEqual(ids.slice(start, start + 2));
      expect(requested.length).toBeLessThanOrEqual(6);
    }
  } finally {
    await act(async () => { list?.unmount(); });
    mountedIndexes = [];
    frames.restore();
  }
});

test('macOS end history mounts only returned rows and keeps measured gaps stable', async () => {
  const frames = animationFrames();
  const ids = Array.from({ length: 1000 }, (_, i) => String(i));
  const requests: string[][] = [];
  const offsets: number[] = [];
  const initial: number[] = [];
  const ref = React.createRef<any>();
  const tree = (visible: string[], request?: ScrollRequest) => (
    <FlatList ref={ref} nativeEndFollowing initialScrollPosition="end" rowIds={ids} renderedRowIds={visible}
      scrollRequest={request} onRenderRows={rows => requests.push(rows)}
      onInitialScrollComplete={event => initial.push(event.y)}>
      {visible.map(id => <Text key={id}>{id}</Text>)}
    </FlatList>
  );
  let list: ReturnType<typeof create> | undefined;
  const native = () => list!.root.findAll(node => typeof node.type === 'string' && node.props.nativeID === 'keel-history')[0]!;
  const cells = () => list!.root.findAll(node => typeof node.type === 'string' && node.props.nativeID === 'keel-history-row');
  const layout = (width: number) => native().props.onLayout({ nativeEvent: { layout: { width, height: 700 } } });
  const scroll = (y: number) => native().props.onScroll({ nativeEvent: {
    contentOffset: { x: 0, y }, contentSize: { width: 860, height: 180000 },
    layoutMeasurement: { width: 860, height: 700 },
  } });
  try {
    await act(async () => { list = create(tree(['998', '999']), {
      createNodeMock: () => ({ scrollTo: ({ y }: { y: number }) => offsets.push(y), scrollToEnd() {} }),
    }); });
    await act(async () => { layout(860); native().props.onContentSizeChange(860, 180000); frames.flush(); });
    expect(initial).toEqual([179300]);
    expect(requests.at(-1)?.at(-1)).toBe('999');
    expect(cells()).toHaveLength(2);
    const beforeWheel = requests.length;
    await act(async () => { scroll(54000); scroll(90000); scroll(89880); });
    expect(requests).toHaveLength(beforeWheel);
    await act(async () => { frames.flush(); });
    expect(requests).toHaveLength(beforeWheel + 1);
    expect(requests.at(-1)).toContain('500');
    const page = requests.at(-1)!;
    expect(page.length).toBeLessThan(100);
    // Small moves keep a buffer. A jump must cover the new viewport in one frame.
    await act(async () => { scroll(497 * 180); frames.flush(); });
    const shifted = requests.at(-1)!;
    expect(shifted).toContain('497');
    expect(shifted.filter(id => !page.includes(id)).length).toBeLessThanOrEqual(6);
    const edge = Number(shifted[0]) + 1;
    await act(async () => { scroll(edge * 180); frames.flush(); });
    expect(requests.at(-1)).toContain(String(edge - 2));
    await act(async () => { scroll(48 * 180); frames.flush(); });
    expect(requests.at(-1)).toEqual(ids.slice(36, 60));
    await act(async () => { list!.update(tree(['500', '501'])); });
    const before = native().props.children[0].props.style.height;
    const measure = (height: number) => cells()[0]!.props.onLayout({ nativeEvent: { layout: { height } } });
    await act(async () => { measure(5678); measure(7538); list!.update(tree(['501'])); });
    expect(native().props.children[0].props.style.height).toBe(before + 7538);
    await act(async () => { layout(420); });
    expect(native().props.children[0].props.style.height).toBe(before + 180);
    await act(async () => { list!.update(tree(['501'], {id:1,target:2200})); });
    await act(async () => { frames.flush(); });
    expect(offsets.at(-1)).toBe(2200);
    await act(async () => { ref.current.scrollToOffset({offset:500}); });
    expect(offsets.at(-1)).toBe(500);
  } finally {
    await act(async () => { list?.unmount(); });
    frames.restore();
  }
});

test('macOS requests the missing tail and honors reading, branching and explicit end requests', async () => {
  const frames = animationFrames();
  let ids = Array.from({length: 120}, (_,i) => String(i));
  const offsets: (number | 'end')[] = [];
  const requests: string[][] = [];
  let list: ReturnType<typeof create> | undefined;
  const ref = React.createRef<any>();
  const tree = (rows: string[], following = true, request?: ScrollRequest) => (
    <FlatList ref={ref} rowIds={ids} renderedRowIds={rows} nativeEndFollowing initialScrollPosition="end"
      scrollRequest={request} scrollToEndOnLayout={following} onRenderRows={next => requests.push(next)}>
      {rows.map(id => <Text key={id}>{id}</Text>)}
    </FlatList>
  );
  const native = () => list!.root.findAll(n => typeof n.type === 'string' && n.props.nativeID === 'keel-history')[0]!;
  const update = async (view: React.ReactElement) => {
    await act(async () => { list!.update(view); });
    await act(async () => { frames.flush(); });
  };
  try {
    await act(async () => { list = create(tree([]), {createNodeMock: () => ({
      scrollTo: ({y}: {y:number}) => offsets.push(y),
      scrollToEnd: () => offsets.push('end'),
    })}); });
    await act(async () => {
      native().props.onLayout({nativeEvent:{layout:{width:860,height:680}}});
      native().props.onContentSizeChange(860,21600);
      frames.flush();
    });
    expect(requests.at(-1)).toContain('119');
    expect(offsets).toEqual([]);
    await update(tree(['119']));
    expect(offsets).toEqual(['end']);
    // Native following has already advanced by the time the JS size event arrives.
    await act(async () => {
      native().props.onContentSizeChange(860,21831);
      frames.flush();
    });
    expect(offsets).toEqual(['end']);
    await act(async () => {
      native().props.onScroll({nativeEvent:{contentOffset:{y:18000,x:0},contentSize:{height:21600},layoutMeasurement:{height:680}}});
      native().props.onContentSizeChange(860,22500);
      frames.flush();
    });
    expect(offsets).toEqual(['end']);
    // A streamed delta can resize the document before the Guest has paused following.
    expect(requests.at(-1)).toContain('100');
    await update(tree(['119'],false));
    expect(native().props.maintainVisibleContentPosition).toEqual({minIndexForVisible:0});
    const reading = requests.length;
    for (const height of [23000, 24000, 26000]) {
      await act(async () => { native().props.onContentSizeChange(860, height); frames.flush(); });
    }
    expect(requests).toHaveLength(reading);
    expect(offsets).toEqual(['end']);
    await update(tree(['119'],true,{id:3,target:'end'}));
    expect(offsets).toEqual(['end', 'end']);
    expect(requests.at(-1)).toContain('119');
    await act(async () => { ref.current.scrollToItem({item:'10',animated:false}); });
    expect(offsets.at(-1)).toBe(1800);
    expect(requests.at(-1)).toContain('10');
    ids = ids.map((id, i) => i === 10 ? 'alternate' : id);
    await update(tree(['119'],false));
    expect(requests.at(-1)).toContain('alternate');
  } finally {
    await act(async () => {list?.unmount();});
    frames.restore();
  }
});

async function mountHistory(ids: string[], following = true) {
  const frames = animationFrames();
  const initial: number[] = [];
  const requests: string[][] = [];
  const scrollToEnd = mock(() => {});
  const tree = (rows: string[], follow = following) => (
    <FlatList rowIds={rows} renderedRowIds={rows.slice(-1)} nativeEndFollowing
      initialScrollPosition="end" scrollToEndOnLayout={follow}
      onRenderRows={next => requests.push(next)} onInitialScrollComplete={({ y }) => initial.push(y)}>
      {rows.slice(-1).map(id => <Text key={id}>{id}</Text>)}
    </FlatList>
  );
  let list: ReturnType<typeof create>;
  const native = () => list.root.findAll(n => typeof n.type === 'string' && n.props.nativeID === 'keel-history')[0]!;
  const measure = (height: number) => act(async () => {
    native().props.onContentSizeChange(860, height);
    frames.flush();
  });
  await act(async () => { list = create(tree(ids), { createNodeMock: () => ({ scrollToEnd }) }); });
  await act(async () => { native().props.onLayout({ nativeEvent: { layout: { width: 860, height: 700 } } }); });
  await measure(ids.length * 180);
  return {
    initial, requests, scrollToEnd, native, measure, flush: frames.flush,
    async update(next: string[], follow = following) {
      await act(async () => { list.update(tree(next, follow)); });
      await act(async () => { frames.flush(); });
    },
    async close() {
      await act(async () => { list.unmount(); });
      frames.restore();
    },
  };
}

test('macOS preserves the reading window when a row arrives before following pauses', async () => {
  const ids = Array.from({ length: 120 }, (_, i) => String(i));
  const history = await mountHistory(ids);
  const scroll = (y: number, height: number) => act(async () => {
    history.native().props.onScroll({
      nativeEvent: { contentOffset: { x: 0, y }, contentSize: { height }, layoutMeasurement: { height: 700 } },
    });
    history.flush();
  });
  try {
    await scroll(1800, 21600);
    expect(history.requests.at(-1)).toContain('10');
    const appended = [...ids, '120'];
    await history.update(appended);
    expect(history.requests.at(-1)).toContain('10');
    await history.update(appended, false);
    expect(history.requests.at(-1)).toContain('10');

    await scroll(21780 - 700, 21780);
    await history.update([...appended, '121', '122', '123', '124'], true);
    expect(history.requests.at(-1)).toContain('124');
  } finally {
    await history.close();
  }
});

test('macOS keeps the same message in view across a prepend and falls back if it disappears', async () => {
  const ids = Array.from({ length: 200 }, (_, i) => String(i));
  const history = await mountHistory(ids, false);
  try {
    const older = Array.from({ length: 90 }, (_, i) => 'older-' + i);
    await history.update([...older, ...ids]);
    await history.measure((older.length + ids.length) * 180);
    expect(history.requests.at(-1)).toContain('196');
    expect(history.requests.at(-1)).not.toContain('106');
    const replacement = Array.from({ length: 400 }, (_, i) => 'replacement-' + i);
    await history.update(replacement);
    expect(history.requests.at(-1)).toContain('replacement-286');
    expect(history.scrollToEnd).toHaveBeenCalledTimes(1);
  } finally {
    await history.close();
  }
});

function receiverList(nativeEndFollowing: boolean, hasTail: boolean) {
  const events: string[] = [];
  const registry = new ComponentRegistry();
  registry.register('FlatList', FlatList);
  const receiver = new Receiver(registry, () => {}, () => {});
  const props = (id: string) => ({
    rowIds: [id], renderedRowIds: hasTail ? [id] : [], nativeEndFollowing, initialScrollPosition: 'end',
    onRenderRows: (ids: string[]) => events.push('requested', ...ids),
    onInitialScrollComplete: () => events.push('ready', id),
  });
  receiver.applyBatch({ version: 1, batchId: 1, operations: [
    { op: 'CREATE', type: 'FlatList', id: 1, props: props('a') },
    { op: 'CREATE', type: '__TEXT__', id: 2, props: { text: 'A' } },
    { op: 'APPEND', id: 0, parentId: 0, childId: 1 },
  ] });
  registry.register('Text', () => null);
  const showTail = () => receiver.applyBatch({ version: 1, batchId: hasTail ? 2 : 4, operations: [
    { op: 'UPDATE', id: 1, props: { renderedRowIds: ['a'] } },
    { op: 'APPEND', id: 1, parentId: 1, childId: 2 },
  ] });
  if (hasTail) showTail();
  return {
    events,
    showTail,
    render: () => receiver.render() as React.ReactElement,
    replace() {
      receiver.applyBatch({ version: 1, batchId: 3, operations: [
        { op: 'UPDATE', id: 1, props: props('b') },
        { op: 'UPDATE', id: 1, props: props('a') },
      ] });
    },
  };
}

test('virtual rows retry a rejected mount request even if the mounted IDs did not change', async () => {
  const guest = receiverList(false, false);
  const obsolete = guest.render();
  guest.replace();
  let list: ReturnType<typeof create>;
  mountedIndexes = [0];
  try {
    await act(async () => { list = create(obsolete); });
    expect(guest.events).toEqual([]);
    await act(async () => { list.update(guest.render()); });
    expect(guest.events).toEqual(['requested', 'a']);
  } finally {
    await act(async () => { list?.unmount(); });
    mountedIndexes = [];
  }
});

test.each([[true, true], [false, true], [true, false]] as const)(
  'a skipped list replacement retries initial delivery after commit (native %s, tail %s)', async (native, hasTail) => {
    const frames = animationFrames();
    const guest = receiverList(native, hasTail);
    let list: ReturnType<typeof create>;
    mountedIndexes = [0];
    const view = () => native
      ? list.root.findAll(n => typeof n.type === 'string' && n.props.nativeID === 'keel-history')[0]!
      : list.root.findByType(nativeListTag);
    try {
      await act(async () => {
        list = create(guest.render(), { createNodeMock: () => ({ scrollToEnd() {}, scrollToOffset() {} }) });
      });
      await act(async () => {
        view().props.onLayout({ nativeEvent: { layout: { width: 600, height: 700 } } });
        view().props.onContentSizeChange(600, 180);
        guest.replace();
        frames.flush();
      });
      expect(guest.events).not.toContain('ready');
      expect(view().props.pointerEvents).toBe('none');
      await act(async () => { list.update(guest.render()); });
      if (!hasTail) {
        expect(guest.events).toEqual(['requested', 'a']);
        expect(view().props.pointerEvents).toBe('none');
        guest.showTail();
        await act(async () => { list.update(guest.render()); });
      }
      await act(async () => { frames.flush(); });
      expect(guest.events).toEqual(['requested', 'a', 'ready', 'a']);
      expect(view().props.pointerEvents).toBeUndefined();
      await act(async () => { frames.flush(); });
      expect(guest.events).toHaveLength(4);
    } finally {
      await act(async () => { list?.unmount(); });
      mountedIndexes = [];
      frames.restore();
    }
  }
);

test('macOS waits for populated history before completing the initial scroll', async () => {
  const history = await mountHistory([]);
  const ids = Array.from({ length: 100 }, (_, i) => String(i));
  try {
    expect(history.initial).toEqual([]);
    expect(history.native().props.pointerEvents).toBeUndefined();
    await history.update(ids);
    expect(history.initial).toEqual([]);
    await history.measure(18000);
    expect(history.initial).toEqual([17300]);
    expect(history.requests.at(-1)).toContain('99');
    expect(history.requests.at(-1)).toContain('94');
    await history.update([]);
    await history.measure(32);
    await history.update(['new']);
    await history.measure(240);
    expect(history.initial).toEqual([17300, 0]);
    expect(history.scrollToEnd).toHaveBeenCalledTimes(2);
    expect(history.requests.at(-1)).toEqual(['new']);
  } finally {
    await history.close();
  }
});

test.each([true, false])('macOS requests appended short rows without wheel events (following %s)', async following => {
  const history = await mountHistory(['a', 'b'], following);
  try {
    await history.update(['a', 'b', 'c']);
    await history.measure(540);
    expect(history.requests).toEqual([['a', 'b'], ['a', 'b', 'c']]);
    await history.measure(570);
    await history.measure(610);
    expect(history.requests).toHaveLength(2);
    expect(history.scrollToEnd).toHaveBeenCalledTimes(1);
  } finally {
    await history.close();
  }
});

test.each([true, false])('macOS expands a short window after replacement (following %s)', async following => {
  const history = await mountHistory(['a', 'b'], following);
  try {
    const ids = Array.from({ length: 100 }, (_, i) => String(i));
    await history.update(ids);
    await history.measure(18000);
    expect(history.requests).toHaveLength(2);
    const next = history.requests.at(-1)!;
    expect(next).toEqual(following ? ids.slice(-12) : ids.slice(0, 12));
    expect(next).toContain(following ? '99' : '0');
    expect(history.scrollToEnd).toHaveBeenCalledTimes(1);
  } finally {
    await history.close();
  }
});

test('macOS keeps the bounded Guest window attached even in longer lists', async () => {
  const history = await mountHistory(['first', 'last']);
  const clipped = () => history.native().props.children.find(
    (child: React.ReactElement<{ nativeID?: string }>) => child.props.nativeID === 'keel-history-row'
  ).props.removeClippedSubviews;
  try {
    expect(clipped()).toBe(false);
    await history.update([...Array.from({ length: 12 }, (_, i) => String(i)), 'last']);
    expect(clipped()).toBe(false);
    await history.update(['first', 'last']);
    expect(clipped()).toBe(false);
  } finally {
    await history.close();
  }
});

test('macOS sizes history from the viewport and measured tail instead of the row count', async () => {
  const ids = Array.from({ length: 22 }, (_, i) => String(i));
  const history = await mountHistory(ids);
  try {
    expect(history.requests[0]).toEqual(ids.slice(-12));
    const cell = history.native().props.children.find(
      (child: React.ReactElement<{ nativeID?: string }>) => child.props.nativeID === 'keel-history-row'
    );
    await act(async () => { cell.props.onLayout({ nativeEvent: { layout: { height: 1600 } } }); });
    await history.measure(21 * 180 + 1600);
    expect(history.requests.at(-1)).toEqual(ids.slice(-4));
    await act(async () => { cell.props.onLayout({ nativeEvent: { layout: { height: 40 } } }); });
    await history.measure(21 * 180 + 40);
    expect(history.requests.at(-1)).toEqual(ids.slice(-13));
    await act(async () => {
      history.native().props.onLayout({ nativeEvent: { layout: { width: 860, height: 1200 } } });
    });
    await history.measure(21 * 180 + 40);
    expect(history.requests.at(-1)).toEqual(ids.slice(-20));
    expect(history.scrollToEnd).toHaveBeenCalledTimes(1);
  } finally {
    await history.close();
  }
});

test('forwards host scroll ownership to native Guest rows and data lists', async () => {
  for (const tree of [
    (enabled: boolean) => <FlatList rowIds={['a']} renderedRowIds={[]} onRenderRows={() => {}}
      scrollEnabled={enabled} />,
    (enabled: boolean) => <FlatList data={['a']} renderItem={() => null} scrollEnabled={enabled} />,
  ]) {
    let list: ReturnType<typeof create> | undefined;
    try {
      await act(async () => { list = create(tree(false)); });
      expect(list!.root.findByType(nativeListTag).props.scrollEnabled).toBe(false);
      await act(async () => { list!.update(tree(true)); });
      expect(list!.root.findByType(nativeListTag).props.scrollEnabled).toBe(true);
    } finally {
      await act(async () => { list?.unmount(); });
    }
  }
});

test('macOS end history forwards scrollEnabled changes to its native scroll view', async () => {
  const tree = (scrollEnabled?: boolean) => (
    <FlatList nativeEndFollowing initialScrollPosition="end" rowIds={['a']} renderedRowIds={[]}
      onRenderRows={() => {}} scrollEnabled={scrollEnabled} />
  );
  let list: ReturnType<typeof create> | undefined;
  const history = () => list!.root.findByProps({ nativeID: 'keel-history' });
  try {
    await act(async () => { list = create(tree()); });
    expect(history().props.scrollEnabled).toBeUndefined();
    await act(async () => { list!.update(tree(false)); });
    expect(history().props.scrollEnabled).toBe(false);
    await act(async () => { list!.update(tree(true)); });
    expect(history().props.scrollEnabled).toBe(true);
  } finally {
    await act(async () => { list?.unmount(); });
  }
});

test.each(['start', 'end'] as const)('a bounded %s list waits for requested cells before a distant jump', async initialScrollPosition => {
  const frames = animationFrames();
  const ids = Array.from({ length: 100 }, (_, i) => String(i));
  const origin = initialScrollPosition === 'start' ? ids.slice(0, 4) : ids.slice(-4);
  const requests: string[][] = [];
  const moves: number[] = [];
  const ref = React.createRef<React.ComponentRef<typeof FlatList>>();
  const tree = (keys: string[]) => (
    <FlatList ref={ref} rowIds={ids} windowedRows initialScrollPosition={initialScrollPosition}
      renderedRowIds={keys} onRenderRows={rows => requests.push(rows)}>
      {keys.map(id => <Text key={id}>{id}</Text>)}
    </FlatList>
  );
  let list: ReturnType<typeof create>;
  const native = () => list.root.findByProps({ nativeID: 'keel-history' });
  const flush = async () => { await act(async () => frames.flush()); };
  try {
    await act(async () => { list = create(tree(origin), { createNodeMock: () => ({
      scrollTo: ({ y }: { y: number }) => moves.push(y),
      scrollToEnd: () => moves.push(17550),
    }) }); });
    await act(async () => {
      native().props.onLayout({nativeEvent:{layout:{width:600,height:450}}});
      native().props.onContentSizeChange(600,18000);
    });
    await flush();
    await flush();
    const originalY = initialScrollPosition === 'start' ? 0 : 17550;
    expect(moves).toEqual([originalY]);
    await act(async () => { ref.current?.scrollToOffset({offset:9000,animated:false}); });
    const destination = requests.at(-1)!;
    expect(destination).toContain('50');
    expect(destination).toContain(initialScrollPosition === 'start' ? '0' : '99');
    expect(destination).not.toContain('25');
    expect(moves).toEqual([originalY]);
    await act(async () => { list.update(tree(destination)); });
    await flush();
    expect(moves).toEqual([originalY]);
    await act(async () => {
      const cells = list.root.findAll(node => typeof node.type === 'string' && node.props.nativeID === 'keel-history-row');
      for (const cell of cells) cell.props.onLayout({ nativeEvent: {layout:{ height:180 } } });
    });
    await flush();
    expect(moves).toEqual([originalY,9000]);
    expect(requests.at(-1)).not.toContain(origin[0]!);
  } finally {
    await act(async () => { list?.unmount(); });
    frames.restore();
  }
});

test('mobile follows growing content until the user scrolls away, then preserves reading position', async () => {
  const frames = animationFrames();
  const ids = ['a', 'b'];
  const end = mock(() => {});
  let list: ReturnType<typeof create>;
  try {
    await act(async () => {
      list = create(<FlatList rowIds={ids} renderedRowIds={ids} windowedRows initialScrollPosition="end"
        scrollToEndOnLayout onRenderRows={() => {}}>
        {ids.map(id => <Text key={id}>{id}</Text>)}
      </FlatList>, {createNodeMock: () => ({scrollToEnd: end})});
    });
    const native = () => list.root.findByProps({nativeID:'keel-history'}).props;
    await act(async () => {
      native().onLayout({nativeEvent:{layout:{width:600,height:450}}});
      native().onContentSizeChange(600,900);
      frames.flush();
    });
    expect(native().actriumScrollToEndOnLayout).toBeUndefined();
    expect(end).toHaveBeenCalledTimes(1);
    await act(async () => { native().onContentSizeChange(600,1100); frames.flush(); });
    expect(end).toHaveBeenCalledTimes(2);
    await act(async () => {
      native().onScroll({nativeEvent:{contentOffset:{x:0,y:300},contentSize:{height:1100},layoutMeasurement:{height:450}}});
      native().onContentSizeChange(600,1300);
      frames.flush();
    });
    expect(end).toHaveBeenCalledTimes(2);
  } finally {
    await act(async () => { list?.unmount(); });
    frames.restore();
  }
});

test('a bounded list keeps the departure viewport, never previously crossed gaps or stale IDs', async () => {
  const frames = animationFrames();
  const ids = Array.from({length: 100}, (_, i) => String(i));
  const requests: string[][] = [];
  let list: ReturnType<typeof create>;
  const tree = (data: string[], keys: string[]) => (
    <FlatList rowIds={data} renderedRowIds={keys} windowedRows retainedRowLimit={4}
      onRenderRows={rows => requests.push(rows)}>
      {keys.map(id => <Text key={id}>{id}</Text>)}
    </FlatList>
  );
  const native = () => list.root.findByProps({ nativeID: 'keel-history' }).props;
  async function move(y: number) {
    await act(async () => {
      native().onScroll({nativeEvent:{contentOffset:{y}, contentSize:{height:18000},layoutMeasurement:{height:350}}});
      frames.flush();
    });
  }
  try {
    await act(async () => { list = create(tree(ids, ids.slice(0, 4)), {createNodeMock: () => ({scrollTo() {}})}); });
    await act(async () => {
      native().onLayout({nativeEvent:{layout:{width:660,height:350}}});
      native().onContentSizeChange(660,18000);
      frames.flush();
    });
    await move(3600);
    expect(requests.at(-1)).toContain('0');
    expect(requests.at(-1)).toContain('1');
    expect(requests.at(-1)).not.toContain('2');
    const previous = requests.at(-1)!;
    await act(async () => {list.update(tree(ids,previous));});
    await move(9000);
    expect(requests.at(-1)).toContain('0');
    expect(requests.at(-1)).not.toContain('20');
    expect(requests.at(-1)).not.toContain('29');
    const next = [...ids];
    next[0] = 'changed';
    await act(async () => {list.update(tree(next,requests.at(-1)!.filter(id => id !== '0')));});
    await move(13500);
    expect(requests.at(-1)).not.toContain('0');
    expect(requests.at(-1)).not.toContain('changed');
  } finally {
    await act(async () => { list?.unmount(); });
    frames.restore();
  }
});
