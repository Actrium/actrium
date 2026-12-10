import { afterEach, expect, mock, test } from 'bun:test';

const platform = { OS: 'ios' };
const nativeModules: { ExpoSpeechRecognition?: { start?: unknown } } = {};

async function loadAvailability() {
  mock.module('react-native', () => ({
    NativeEventEmitter: class {},
    NativeModules: nativeModules,
    Platform: platform,
  }));
  return (await import('./use-guest-speech')).isGuestSpeechAvailable;
}

afterEach(() => {
  mock.restore();
});

test('makes Guest speech recognition available on iOS and macOS', async () => {
  nativeModules.ExpoSpeechRecognition = { start() {} };
  const isGuestSpeechAvailable = await loadAvailability();
  for (const os of ['ios', 'macos']) {
    platform.OS = os;
    expect(isGuestSpeechAvailable()).toBe(true);
  }
});

test('keeps Guest speech recognition unavailable on unsupported platforms', async () => {
  nativeModules.ExpoSpeechRecognition = { start() {} };
  const isGuestSpeechAvailable = await loadAvailability();
  for (const os of ['android', 'windows', 'web']) {
    platform.OS = os;
    expect(isGuestSpeechAvailable()).toBe(false);
  }
});

test('keeps Guest speech recognition unavailable without the native start method', async () => {
  const isGuestSpeechAvailable = await loadAvailability();
  for (const os of ['ios', 'macos']) {
    platform.OS = os;
    nativeModules.ExpoSpeechRecognition = undefined;
    expect(isGuestSpeechAvailable()).toBe(false);
    nativeModules.ExpoSpeechRecognition = {};
    expect(isGuestSpeechAvailable()).toBe(false);
  }
});
