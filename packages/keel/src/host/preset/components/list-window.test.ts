import { expect, test } from 'bun:test';
import { historyLayout, rowWindow, scrollReserve, rememberVisibleRows } from './list-window';

const ids = Array.from({ length: 1000 }, (_, i) => String(i));
const measured = (height: number) => historyLayout(ids, new Map(ids.map(id => [id, height])));

test('a row taller than the screen still prepares adjacent rows on both sides', () => {
  const layout = measured(5000);
  const page = rowWindow(ids, layout, 500 * 5000 + 2500, 450, 0);
  expect(page.rows).toEqual(ids.slice(498, 503));
  expect(page.index).toBe(500);
  expect(page.inset).toBe(2500);
  expect(rowWindow(ids, layout, 5000000, 450, 0).rows).toEqual(ids.slice(-3));
});

test('reserve follows wheel velocity and keeps a bounded reverse margin', () => {
  const layout = measured(100);
  const up = scrollReserve(-600, 16, 500, 100);
  expect(up).toBe(-1500);
  expect(scrollReserve(600, 16, 500, 100)).toBe(1500);
  expect(scrollReserve(10, 16, 500, 100)).toBe(0);
  expect(rowWindow(ids, layout, 50000, 500, up).rows).toEqual(ids.slice(488, 515));
  expect(rowWindow(ids, layout, 50000, 500, -up).rows).toEqual(ids.slice(490, 517));
  expect(rowWindow(ids, layout, 50000, 500, 0).rows).toEqual(ids.slice(490, 515));
});

test('very short rows limit speculative work without limiting the visible range', () => {
  const layout = measured(5);
  expect(rowWindow(ids, layout, 2500, 500, 0).rows).toEqual(ids.slice(488, 612));
  expect(rowWindow([], historyLayout([], new Map()), 0, 450, 0).rows).toEqual([]);
});

import { recordLayout, trackMotion, type Motion } from './list-motion';

test('only new cells affect latency and directional reserves expire after idle', async () => {
  const motion: Motion = { reserve: 0, latency: 160, requested: ['new'], requestedAt: Date.now() - 300 };
  recordLayout(motion, 'already-rendered');
  expect(motion.latency).toBe(160);
  recordLayout(motion, 'new');
  expect(motion.latency).toBeGreaterThan(160);
  const refreshes: number[] = [];
  const size = { viewport: 500, offset: 5400, content: 18000 };
  const refresh = (offset: number) => { refreshes.push(offset); };
  trackMotion(motion, size, size.offset, refresh);
  expect(motion.departing).toBeUndefined();
  trackMotion(motion, size, 4400, refresh);
  expect(motion.departing).toBe(true);
  motion.departing = false;
  expect(motion.reserve).toBe(-1500);
  trackMotion(motion, size, 5600, refresh);
  expect(motion.reserve).toBe(1500);
  expect(motion.departing).toBe(false);
  // Content can settle before the reserve contracts after a longer pause.
  motion.lastTime = Date.now() - 100;
  trackMotion(motion, size, 5620, refresh);
  expect(motion.departing).toBe(true);
  motion.departing = false;
  size.offset = 5600;
  await Bun.sleep(300);
  expect(motion.reserve).toBe(0);
  expect(refreshes).toEqual([5600]);
  trackMotion(motion, size, 5800, refresh);
  expect(motion.departing).toBe(true);
  clearTimeout(motion.idle);
});

test('only recently visible, already rendered rows survive a reversal', () => {
  const layout = measured(100);
  const recent = new Set<string>();
  const remember = (first: number, mounted: string[]) => rememberVisibleRows(
    recent, rowWindow(ids, layout, first * 100, 200, 0), layout, 200, mounted, 4,
  );
  remember(10, ['9', '10', '11', '12']);
  expect([...recent]).toEqual(['10', '11']);
  remember(30, ['30']);
  expect([...recent]).toEqual(['10', '11', '30']);
  remember(10, ['10', '11']);
  remember(60, ['60', '61']);
  expect([...recent]).toEqual(['10', '11', '60', '61']);
});

test('fast prefetch limits unknown heights on both sides without capping visible rows', () => {
  const layout = historyLayout(ids, new Map());
  const page = () => rowWindow(ids, layout, 18000, 900, -2700, 2).rows;
  expect(page()).toEqual(ids.slice(98, 107));
  layout.set('99', 180);
  layout.set('106', 180);
  expect(page()).toEqual(ids.slice(97, 108));
  expect(rowWindow(ids, layout, 0, 900, 2700, 2).rows).toEqual(ids.slice(0, 7));
  expect(rowWindow(ids, layout, 180000, 900, -2700, 2).rows).toEqual(ids.slice(-7));
  expect(rowWindow(ids, layout, 18000, 900, 0, 2).rows).toEqual(ids.slice(90,115));
});
