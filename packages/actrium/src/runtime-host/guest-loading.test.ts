import { expect, test } from 'bun:test';
import { guestLoadingColors } from './guest-loading';

test('macOS exposes the native workspace in both loading stages', () => {
  expect(guestLoadingColors('macos')).toEqual({
    waiting: 'transparent',
    guest: 'transparent',
  });
});

for (const platform of ['ios', 'windows', 'android']) {
  test(`${platform} keeps the existing loading colors`, () => {
    expect(guestLoadingColors(platform)).toEqual({
      waiting: '#1f1f1f',
      guest: '#101827',
    });
  });
}
