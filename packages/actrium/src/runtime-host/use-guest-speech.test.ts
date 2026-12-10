import { expect, test } from 'bun:test';
import { availableGuestSpeechModule } from './guest-speech-platform';

const nativeModule = { start() {} };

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
