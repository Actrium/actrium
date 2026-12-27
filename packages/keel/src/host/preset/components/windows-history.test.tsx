import { expect, mock, test } from 'bun:test';
import React from 'react';
import { Platform, Text } from 'react-native';
import { act, create } from 'react-test-renderer';
import type { ScrollRequest } from '../../../shared/style-types';
import { FlatList } from './flat-list';

const ids = Array.from({ length: 100 }, (_, i) => String(i));

async function history(rendered = ids.slice(-12)) {
  const { requestAnimationFrame, cancelAnimationFrame } = globalThis;
  const os = Platform.OS;
  Object.assign(Platform, { OS: 'windows' });
  const frames = new Map<number, FrameRequestCallback>();
  let next = 0;
  globalThis.requestAnimationFrame = (callback) => {
    frames.set(++next, callback);
    return next;
  };
  globalThis.cancelAnimationFrame = (id) => {
    frames.delete(id);
  };
  const flush = () =>
    act(async () => {
      const batch = [...frames.values()];
      frames.clear();
      for (const run of batch) run(0);
    });
  const requests: string[][] = [];
  const end = mock(() => {});
  const scrollTo = mock((_options: { y: number }) => {});
  const initial = mock(() => {});
  const ref = React.createRef<any>();
  const tree = (rows: string[], follow = true, request?: ScrollRequest, data = ids) => (
    <FlatList
      ref={ref}
      rowIds={data}
      renderedRowIds={rows}
      initialNumToRender={12}
      initialScrollPosition="end"
      scrollToEndOnLayout={follow}
      scrollRequest={request}
      onInitialScrollComplete={initial}
      onRenderRows={(rows) => requests.push(rows)}
    >
      {rows.map((id) => (
        <Text key={id}>{id}</Text>
      ))}
    </FlatList>
  );
  let list: ReturnType<typeof create>;
  const native = () => list.root.findByProps({ nativeID: 'keel-history' });
  const cells = () =>
    list.root.findAll((n) => typeof n.type === 'string' && n.props.nativeID === 'keel-history-row');
  const measure = () => act(async () => {
    for (const cell of cells()) cell.props.onLayout({ nativeEvent: { layout: { height: 180 } } });
  });
  const layout = (width = 600, height = 360) =>
    native().props.onLayout({ nativeEvent: { layout: { width, height } } });
  const content = (height: number) => native().props.onContentSizeChange(600, height);
  const scroll = (y: number, height = 18000) =>
    native().props.onScroll({
      nativeEvent: {
        contentOffset: { x: 0, y },
        contentSize: { width: 600, height },
        layoutMeasurement: { width: 600, height: 360 },
      },
    });
  const close = async () => {
    await act(async () => list?.unmount());
    Object.assign(Platform, { OS: os });
    if (requestAnimationFrame === undefined) Reflect.deleteProperty(globalThis, 'requestAnimationFrame');
    else globalThis.requestAnimationFrame = requestAnimationFrame;
    if (cancelAnimationFrame === undefined) Reflect.deleteProperty(globalThis, 'cancelAnimationFrame');
    else globalThis.cancelAnimationFrame = cancelAnimationFrame;
  };
  try {
    await act(async () => {
      list = create(tree(rendered), {
        createNodeMock: () => ({
          scrollToEnd: end,
          scrollTo,
          scrollToOffset: ({ offset }: { offset: number }) => scrollTo({ y: offset }),
        }),
      });
    });
    const opening = cells().length;
    await act(async () => {
      layout();
      content(18000);
    });
    await flush();
    return {
      end,
      scrollTo,
      initial,
      requests,
      cells,
      measure,
      native,
      opening,
      close,
      layout,
      content,
      scroll,
      flush,
      ref,
      update: (...args: Parameters<typeof tree>) =>
        act(async () => {
          list.update(tree(...args));
        }),
    };
  } catch (error) {
    await close();
    throw error;
  }
}

test('Windows measures a bounded tail and evicts offscreen replies even when the Guest supplied twelve', async () => {
  const h = await history();
  try {
    expect(h.opening).toBeLessThanOrEqual(4);
    expect(h.initial).toHaveBeenCalledTimes(1);
    expect(h.requests.at(-1)).toContain('99');
    const last = h.cells().at(-1)!;
    await act(async () => {
      last.props.onLayout({ nativeEvent: { layout: { height: 5000 } } });
      h.content(22820);
    });
    await h.flush();
    // The last reply spans many screens. Retain its two neighbours so that
    // the preceding exchange is already mounted when the reader reaches it.
    expect(h.requests.at(-1)).toEqual(['97', '98', '99']);
    expect(h.cells()).toHaveLength(3);
    expect(h.end.mock.calls.length).toBeGreaterThan(1);
    await act(async () => {
      h.layout(400, 900);
    });
    await h.flush();
    expect(h.requests.at(-1)!.length).toBeGreaterThan(2);
  } finally {
    await h.close();
  }
});

async function measureWindow(h: Awaited<ReturnType<typeof history>>, frames: number) {
  for (let frame = 0; frame < frames; frame++) {
    await h.update(h.requests.at(-1)!, false);
    await h.measure();
    await h.flush();
  }
}

test('Windows prepares a four-screen reversal before the Guest can respond', async () => {
  const h = await history();
  try {
    await act(async () => h.scroll(9000));
    await h.flush();
    // Two visible rows and at most four unmeasured rows on either side.
    expect(h.requests.at(-1)).toEqual(ids.slice(46, 56));
    await measureWindow(h, 2);
    const before = h.requests.at(-1)!;
    expect(before).toContain('42');
    expect(before).toContain('59');
    await h.update(before, false);
    await act(async () => h.scroll(10440));
    await h.flush();
    expect(h.cells().some((cell) => cell.findByType(Text).props.children === '58')).toBe(true);
  } finally {
    await h.close();
  }
});

test('Windows fills a tall viewport with short rows without a large initial Guest batch', async () => {
  const h = await history(ids.slice(-4));
  try {
    await act(async () => h.layout(900, 818));
    await h.flush();
    expect(h.requests.at(-1)!.length).toBeLessThanOrEqual(9);
    const measured = new Set<string>();
    for (let frame = 0; frame < 10; frame++) {
      const rows = h.requests.at(-1)!;
      await h.update(rows);
      await act(async () => {
        for (const cell of h.cells()) {
          measured.add(cell.findByType(Text).props.children);
          cell.props.onLayout({ nativeEvent: { layout: { height: 120 } } });
        }
        h.content(18000 - 60 * measured.size);
      });
      await h.flush();
    }
    // The bottom plus four screenfuls spans 35 of these rows.
    expect(h.requests.at(-1)).toEqual(ids.slice(-35));
  } finally {
    await h.close();
  }
});

test('Windows wheel beats queued streaming growth, and explicit return resumes following', async () => {
  const h = await history();
  try {
    const count = h.end.mock.calls.length;
    await act(async () => {
      h.content(18180);
      h.scroll(16000, 18180);
    });
    await h.flush();
    expect(h.end).toHaveBeenCalledTimes(count);
    await h.update(h.requests.at(-1)!, false);
    await act(async () => {
      h.content(18360);
    });
    await h.flush();
    expect(h.end).toHaveBeenCalledTimes(count);
    await h.update(ids.slice(-4), true, { id: 1, target: 'end' });
    await h.flush();
    expect(h.requests.at(-1)).toContain('99');
    await h.measure();
    await h.flush();
    expect(h.end.mock.calls.length).toBeGreaterThan(count);
    const resumed = h.end.mock.calls.length;
    await act(async () => {
      h.content(18540);
    });
    await h.flush();
    expect(h.end.mock.calls.length).toBeGreaterThan(resumed);
    expect(h.initial).toHaveBeenCalledTimes(1);
  } finally {
    await h.close();
  }
});

test('Windows resumes following when the Guest re-enables scrollToEndOnLayout without a jump', async () => {
  const h = await history();
  try {
    const initial = h.end.mock.calls.length;
    await act(async () => h.scroll(3600));
    await h.flush();
    const rows = [...h.requests.at(-1)!, '99'];
    await h.update(rows, false);
    await h.flush();
    expect(h.end).toHaveBeenCalledTimes(initial);

    await h.update(rows, true);
    await act(async () => h.content(18180));
    await h.flush();
    expect(h.end).toHaveBeenCalledTimes(initial + 1);
    expect(h.requests.at(-1)).toContain('99');

    // A streaming render with the same flag must still respect a later wheel tick.
    await act(async () => h.scroll(17820, 18180));
    await act(async () => h.scroll(3600, 18180));
    await h.update(rows, true);
    await act(async () => h.content(18360));
    await h.flush();
    expect(h.end).toHaveBeenCalledTimes(initial + 1);
  } finally {
    await h.close();
  }
});

test('Windows coalesces direction changes and does not evict the reading anchor on a prepend', async () => {
  const h = await history();
  try {
    const before = h.requests.length;
    await act(async () => {
      h.scroll(12000);
      h.scroll(3600);
      h.scroll(5400);
    });
    await h.flush();
    expect(h.requests.length).toBe(before + 1);
    const rows = h.requests.at(-1)!;
    expect(rows).toContain('30');
    expect(rows).not.toContain('66');
    // Two visible rows, eight behind and thirteen ahead.
    expect(rows.length).toBeLessThanOrEqual(23);
    await h.update(rows, false);
    await h.flush();
    await h.update(rows, false, undefined, ['older', ...ids]);
    await act(async () => h.content(18180));
    await h.flush();
    expect(h.scrollTo.mock.calls.at(-1)?.[0].y).toBe(5580);
    expect(h.requests.at(-1)).toContain('30');
  } finally {
    await h.close();
  }
});

test('Windows waits for the Guest tail and requests the destination before an imperative jump', async () => {
  const h = await history([]);
  try {
    expect(h.initial).not.toHaveBeenCalled();
    expect(h.requests.at(-1)).toContain('99');
    await h.update(h.requests.at(-1)!);
    await h.flush();
    expect(h.initial).toHaveBeenCalledTimes(1);
    await act(async () => {
      h.ref.current.scrollToIndex({ index: 10, animated: false });
    });
    await h.flush();
    expect(h.requests.at(-1)).toContain('10');
    expect(h.cells().length).toBeGreaterThan(0);
    expect(h.scrollTo).not.toHaveBeenCalled();
    await h.update(h.requests.at(-1)!);
    await h.flush();
    expect(h.scrollTo).not.toHaveBeenCalled();
    await h.measure();
    await h.flush();
    expect(h.scrollTo.mock.calls.at(-1)?.[0].y).toBe(1800);
  } finally {
    await h.close();
  }
});

test('Windows keeps a numeric end jump at the actual bottom when an evicted streaming row grew', async () => {
  const h = await history();
  try {
    await act(async () => h.scroll(3600));
    await h.flush();
    await h.update(h.requests.at(-1)!, false);
    await h.flush();
    const count = h.end.mock.calls.length;
    await act(async () => h.ref.current.scrollToOffset({ offset: 17640, animated: false }));
    await h.flush();
    await h.update(h.requests.at(-1)!, false);
    await h.measure();
    await act(async () => h.content(18600));
    await h.flush();
    expect(h.end.mock.calls.length).toBeGreaterThan(count);
  } finally {
    await h.close();
  }
});

test('Windows follows an appended row and recalculates short history after it is emptied', async () => {
  const h = await history();
  try {
    const next = [...ids, '100'];
    await h.update(['98', '99', '100'], true, undefined, next);
    await h.flush();
    expect(h.requests.at(-1)).toContain('100');
    await act(async () => h.content(18180));
    await h.flush();
    expect(h.end).toHaveBeenCalledTimes(2);
    await h.update([], true, undefined, []);
    await h.flush();
    await h.update(['new'], true, undefined, ['new']);
    await act(async () => h.content(80));
    await h.flush();
    await h.flush();
    expect(h.initial).toHaveBeenCalledTimes(2);
    expect(h.requests.at(-1)).toEqual(['new']);
  } finally {
    await h.close();
  }
});

test('Windows keeps the old viewport through the destination commit, then releases it', async () => {
  const h = await history();
  try {
    await act(async () => h.ref.current.scrollToOffset({ offset: 3600, animated: false }));
    await h.flush();
    const incoming = h.requests.at(-1)!;
    expect(incoming).toContain('20');
    expect(incoming).toContain('99');
    await h.update(incoming, false);
    await h.measure();
    await h.flush();
    expect(h.scrollTo.mock.calls.at(-1)?.[0].y).toBe(3600);
    await act(async () => h.scroll(3600));
    await h.flush();
    expect(h.requests.at(-1)).not.toContain('99');
    expect(h.requests.at(-1)).toContain('20');
  } finally {
    await h.close();
  }
});

test('Windows gives new wheel input priority over an in-flight jump to a streaming tail', async () => {
  const h = await history();
  try {
    await act(async () => h.scroll(7200));
    await h.flush();
    const page = h.requests.at(-1)!;
    await h.update(page, false);
    await h.flush();
    const count = h.end.mock.calls.length;
    await h.update(page, true, { id: 3, target: 'end' });
    await h.flush();
    const late = h.requests.at(-1)!;
    await act(async () => h.scroll(7020));
    await h.update(late, true, { id: 3, target: 'end' });
    await act(async () => h.content(18500));
    await h.flush();
    expect(h.end).toHaveBeenCalledTimes(count);
    expect(h.requests.at(-1)).toContain('39');
  } finally {
    await h.close();
  }
});

test('Windows keeps a Guest-supplied streaming reply mounted without pinning its neighbours', async () => {
  const h = await history();
  try {
    await act(async () => h.scroll(5400));
    await h.flush();
    const requested = h.requests.at(-1)!;
    expect(requested).not.toContain('99');
    await h.update([...requested, '98', '99'], false);
    const rendered = () => h.cells().map((cell) => cell.findByType(Text).props.children);
    expect(rendered()).toContain('99');
    expect(rendered()).not.toContain('98');
    const count = h.end.mock.calls.length;
    for (const height of [360, 740, 1200]) {
      await act(async () => {
        h.cells()
          .at(-1)!
          .props.onLayout({ nativeEvent: { layout: { height } } });
        h.content(17820 + height);
      });
      await h.flush();
      expect(rendered()).toContain('30');
      expect(rendered()).toContain('99');
    }
    expect(h.end).toHaveBeenCalledTimes(count);
    expect(h.scrollTo).not.toHaveBeenCalled();
    await h.update(requested, false);
    expect(rendered()).not.toContain('99');
  } finally {
    await h.close();
  }
});

test('Windows moves the reserve on a reversal and releases the extra rows when idle', async () => {
  const h = await history();
  try {
    await act(async () => {
      h.scroll(7200);
      h.scroll(5400);
    });
    await h.flush();
    await measureWindow(h, 3);
    const up = h.requests.at(-1)!;
    expect(up).toEqual(ids.slice(17, 40));
    await act(async () => {
      h.scroll(6000);
      h.scroll(7200);
    });
    await h.flush();
    await measureWindow(h, 4);
    const down = h.requests.at(-1)!;
    expect(down).toEqual(ids.slice(32, 55));
    await Bun.sleep(250);
    await h.flush();
    const idle = h.requests.at(-1)!;
    expect(idle).toEqual(ids.slice(32, 50));
  } finally {
    await h.close();
  }
});

test('Windows compensates reflow above the reader without following a growing tail', async () => {
  const h = await history();
  try {
    await act(async () => h.scroll(5415));
    await h.flush();
    await h.update(h.requests.at(-1)!, false);
    await h.flush();
    const before = h.cells().find((cell) => cell.findByType(Text).props.children === '29')!;
    await act(async () => {
      before.props.onLayout({ nativeEvent: { layout: { height: 480 } } });
      h.content(18300);
    });
    await h.flush();
    expect(h.scrollTo.mock.calls.at(-1)?.[0].y).toBe(5715);
    expect(h.requests.at(-1)).toContain('30');
    expect(h.end).toHaveBeenCalledTimes(1);
  } finally {
    await h.close();
  }
});

test('Windows lets the first small wheel frames escape the follow threshold during streaming', async () => {
  const h = await history();
  try {
    const count = h.end.mock.calls.length;
    // RNW animates a wheel tick. The first sample is still inside the 40-point follow zone.
    await act(async () => h.scroll(17636));
    await h.flush();
    await act(async () => {
      h.content(18015);
      h.scroll(17623, 18015);
    });
    await h.flush();
    await act(async () => h.scroll(17520, 18015));
    await h.flush();
    expect(h.end).toHaveBeenCalledTimes(count);
    await act(async () => h.scroll(17655, 18015));
    await h.flush();
    await act(async () => h.content(18150));
    await h.flush();
    expect(h.end).toHaveBeenCalledTimes(count + 1);
  } finally {
    await h.close();
  }
});

test('Windows does not interpret a delayed acknowledgement of an earlier tail as a wheel tick', async () => {
  const h = await history();
  try {
    await act(async () => h.scroll(17640));
    await act(async () => h.content(18100));
    await h.flush();
    await act(async () => h.content(18200));
    await h.flush();
    const before = h.end.mock.calls.length;
    await act(async () => h.scroll(17740, 18200));
    await act(async () => h.content(18300));
    await h.flush();
    expect(h.end).toHaveBeenCalledTimes(before + 1);
  } finally {
    await h.close();
  }
});
