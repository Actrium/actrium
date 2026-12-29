import { afterEach, beforeEach, expect, jest, test } from 'bun:test';

import { createPresentPacer } from './present-pacing';

const INTERVAL_MS = 150;

function harness(intervalMs = INTERVAL_MS) {
  let clock = 0;
  const presented: number[] = [];
  const pacer = createPresentPacer(() => presented.push(clock), intervalMs, () => clock);
  const advance = (ms: number) => {
    clock += ms;
    jest.advanceTimersByTime(ms);
  };
  return { pacer, presented, advance };
}

beforeEach(() => {
  jest.useFakeTimers();
});

afterEach(() => {
  jest.useRealTimers();
});

test('presents the first update immediately', () => {
  const { pacer, presented, advance } = harness();
  pacer.request();
  expect(presented).toEqual([0]);
  advance(1_000);
  expect(presented).toEqual([0]);
});

test('keeps presenting on the interval while updates continue', () => {
  const { pacer, presented, advance } = harness();
  // A spinner tick every 67 ms values a trailing-only debounce at nothing.
  for (let tick = 0; tick < 30; tick += 1) {
    pacer.request();
    advance(67);
  }
  // 30 ticks span 2010 ms: the leading frame plus one per interval.
  expect(presented).toEqual([0, 201, 402, 603, 804, 1005, 1206, 1407, 1608, 1809, 2010]);
});

test('presents the trailing update once the Guest settles', () => {
  const { pacer, presented, advance } = harness();
  pacer.request();
  advance(100);
  pacer.request();
  expect(presented).toEqual([0]);
  advance(50);
  expect(presented).toEqual([0, 150]);
  advance(1_000);
  expect(presented).toEqual([0, 150]);
});

test('coalesces a burst into the latest trailing presentation', () => {
  const { pacer, presented, advance } = harness();
  pacer.request();
  advance(1_000);
  pacer.request();
  advance(10);
  pacer.request();
  advance(10);
  pacer.request();
  advance(130);
  expect(presented).toEqual([0, 1_000, 1_150]);
});

test('dispose drops the pending trailing presentation', () => {
  const { pacer, presented, advance } = harness();
  pacer.request();
  advance(100);
  pacer.request();
  pacer.dispose();
  advance(1_000);
  expect(presented).toEqual([0]);
});

test('requests after dispose present on the next interval', () => {
  const { pacer, presented, advance } = harness();
  pacer.request();
  pacer.dispose();
  pacer.request();
  expect(presented).toEqual([0]);
  advance(INTERVAL_MS);
  expect(presented).toEqual([0, 150]);
});
