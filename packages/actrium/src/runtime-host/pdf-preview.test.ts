import { expect, test } from 'bun:test';
import { pageLayout, pdfPage } from './pdf-preview';

test('page layout maps a continuous viewport to mixed page sizes and bounded neighbors', () => {
  const layout = pageLayout(1000, 100, new Map([[0, 2], [1, 1]]));
  expect(layout.top(1)).toBe(212);
  expect(layout.top(2)).toBe(324);
  expect(layout.indexAt(221)).toBe(1);
  expect(layout.indexAt(layout.height)).toBe(999);
  expect(layout.range(212, 90)).toEqual([0, 1, 2]);
});

test('a tall viewport with panoramic pages still requests a bounded window', () => {
  const layout = pageLayout(5000, 500, new Map([[0, 0.01]]), 2400);
  expect(layout.range(50000, 2400).length).toBeLessThanOrEqual(6);
});

test('untrusted page results cannot supply URLs or unbounded geometry', () => {
  const page = { base64: '/9j/AAAA', width: 600, height: 800, count: 2 };
  expect(pdfPage(page, 0).uri).toBe('data:image/jpeg;base64,/9j/AAAA');
  for (const input of [{ base64: 'https://example.com' }, { width: 0 }, { height: Infinity }, { count: 100001 }]) {
    expect(() => pdfPage({ ...page, ...input }, 0)).toThrow();
  }
  expect(() => pdfPage(page, 2)).toThrow();
});
