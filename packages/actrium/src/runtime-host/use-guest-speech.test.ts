import { expect, mock, test } from 'bun:test';
import React, { act } from 'react';
import { availableGuestSpeechModule, isGuestSpeechTabActive } from './guest-speech-platform';

const nativeModule = { start() {} };

const speechListeners = new Map<string, Set<(event: unknown) => void>>();
const nativeSpeech = {
  requestPermissionsAsync: mock(async () => ({ granted: true })),
  start: mock((_options: unknown) => {}),
  stop: mock(() => {}),
  abort: mock(() => {}),
};
const emitSpeechEvent = (name: string, event: unknown = null) => {
  for (const listener of speechListeners.get(name) ?? []) listener(event);
};

class MockNativeEventEmitter {
  addListener(name: string, listener: (event: unknown) => void) {
    const listeners = speechListeners.get(name) ?? new Set();
    listeners.add(listener);
    speechListeners.set(name, listeners);
    return {
      remove: () => {
        listeners.delete(listener);
      },
    };
  }
}

mock.module('react-native', () => ({
  Platform: { OS: 'ios' },
  NativeModules: { ExpoSpeechRecognition: nativeSpeech },
  NativeEventEmitter: MockNativeEventEmitter,
}));

const { create } = require('react-test-renderer') as {
  create(element: React.ReactElement): {
    update(element: React.ReactElement): void;
    unmount(): void;
  };
};
const testGlobals = globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT?: boolean };

test('treats a missing overview flag as an active single tab', () => {
  expect(isGuestSpeechTabActive(undefined)).toBe(true);
  expect(isGuestSpeechTabActive(false)).toBe(true);
  expect(isGuestSpeechTabActive(true)).toBe(false);
});

test('makes Guest speech recognition available on iOS and macOS', () => {
  for (const os of ['ios', 'macos']) {
    expect(availableGuestSpeechModule(os, nativeModule)).toBe(nativeModule);
  }
});

test('keeps Guest speech recognition unavailable on unsupported platforms', () => {
  for (const os of ['android', 'windows', 'web']) {
    expect(availableGuestSpeechModule(os, nativeModule)).toBeUndefined();
  }
});

test('keeps Guest speech recognition unavailable without the native start method', () => {
  for (const os of ['ios', 'macos']) {
    expect(availableGuestSpeechModule(os, undefined)).toBeUndefined();
    expect(availableGuestSpeechModule(os, {})).toBeUndefined();
  }
});

test('cancels an in-flight recording when the tab leaves the foreground', async () => {
  const previousActEnvironment = testGlobals.IS_REACT_ACT_ENVIRONMENT;
  testGlobals.IS_REACT_ACT_ENVIRONMENT = true;
  const { useGuestSpeech } = await import('./use-guest-speech');

  let latest: ReturnType<typeof useGuestSpeech> | undefined;
  const Harness = ({ allowed }: { allowed: boolean }) => {
    latest = useGuestSpeech(allowed);
    return null;
  };

  let renderer: ReturnType<typeof create> | undefined;
  act(() => {
    renderer = create(React.createElement(Harness, { allowed: true }));
  });
  if (!latest || !renderer) throw new Error('The speech harness did not render.');

  let recording: Promise<{ ok: true } | { ok: false; error: unknown }> | undefined;
  act(() => {
    recording = latest!.request({ locale: 'zh-CN' }).then(
      () => ({ ok: true as const }),
      (error: unknown) => ({ ok: false as const, error })
    );
  });
  if (!recording) throw new Error('The speech request did not start.');
  // Flush the permission promise so the native capture has started.
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
  act(() => emitSpeechEvent('start'));
  expect(nativeSpeech.start).toHaveBeenCalledTimes(1);
  expect(latest.active).toBe(true);

  act(() => {
    renderer!.update(React.createElement(Harness, { allowed: false }));
  });
  let outcome: Awaited<typeof recording> | undefined;
  await act(async () => {
    outcome = await recording;
  });
  if (!outcome) throw new Error('The speech request did not settle.');
  expect(outcome.ok).toBe(false);
  expect(String(outcome.ok ? '' : outcome.error)).toContain('cancelled');
  expect(nativeSpeech.abort).toHaveBeenCalledTimes(1);
  expect(latest.active).toBe(false);
  await expect(latest.request({ locale: 'zh-CN' })).rejects.toThrow('active, authorized tab');

  act(() => renderer!.unmount());
  testGlobals.IS_REACT_ACT_ENVIRONMENT = previousActEnvironment;
});
