import { expect, spyOn, test } from 'bun:test';
import React from 'react';
import { Platform, Text as RNText } from 'react-native';
import { act, create } from 'react-test-renderer';
import { Text, type TextProps } from './text';

async function renderedStyle(style: TextProps['style']) {
  let renderer!: ReturnType<typeof create>;
  await act(async () => {
    renderer = create(<Text style={style}>Session</Text>);
  });
  try {
    return renderer.root.findByType(RNText).props.style;
  } finally {
    await act(async () => renderer.unmount());
  }
}

test('iOS Text drops cursor without mutating Guest styles and warns once in development', async () => {
  const style = Object.freeze({ cursor: 'pointer', color: 'red' } as const);
  const dev = globalThis.__DEV__;
  const warn = spyOn(console, 'warn').mockImplementation(() => {});
  try {
    globalThis.__DEV__ = true;
    expect(await renderedStyle(style)).toEqual({ color: 'red' });
    expect(await renderedStyle([false, [style, null], { fontSize: 14 }])).toEqual([
      false, [{ color: 'red' }, null], { fontSize: 14 },
    ]);
    expect(warn.mock.calls.filter(([message]) => String(message).includes('cursor'))).toHaveLength(1);
  } finally {
    warn.mockRestore();
    if (dev === undefined) delete globalThis.__DEV__;
    else globalThis.__DEV__ = dev;
  }
});

test('iOS Text reuses styles without cursor', async () => {
  const styles = [{ color: 'red' }, { fontSize: 14 }];
  expect(await renderedStyle(styles)).toBe(styles);
  expect(await renderedStyle(styles[0])).toBe(styles[0]);
  expect(await renderedStyle(undefined)).toBeUndefined();
});

test('other platforms keep the original Text cursor', async () => {
  const original = Platform.OS;
  const style = { cursor: 'pointer' } as const;
  try {
    for (const os of ['macos', 'windows', 'android']) {
      Object.assign(Platform, { OS: os });
      expect(await renderedStyle(style)).toBe(style);
    }
  } finally {
    Object.assign(Platform, { OS: original });
  }
});
