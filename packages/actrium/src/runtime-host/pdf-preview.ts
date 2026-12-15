import { isValidBase64 } from './base64';

export type PdfSource = {
  kind: 'pdf';
  name: string;
  page: (index: number) => Promise<unknown>;
  dispose?: () => void;
  openExternal: () => Promise<void>;
};

export type PdfPage = { count: number; ratio: number; uri: string };

export function pdfPage(value: unknown, index: number): PdfPage {
  const { width, height, count, base64 } = (value ?? {}) as Record<string, unknown>;
  const positive = (n: unknown): n is number => typeof n === 'number' && Number.isSafeInteger(n) && n > 0;
  if (!positive(count) || count > 100000 || index < 0 || index >= count ||
      !positive(width) || !positive(height) || width > 4096 || height > 4096 || width * height > 2000000 ||
      typeof base64 !== 'string' || base64.length > 2796204 || !base64.startsWith('/9j/') || !isValidBase64(base64)) {
    throw new Error('Invalid PDF page.');
  }
  return { count, ratio: height / width, uri: 'data:image/jpeg;base64,' + base64 };
}

// Use the first page as an estimate until a page has actually been rendered.
export function pageLayout(count: number, width: number, ratios: ReadonlyMap<number, number>, viewportHeight = 0) {
  const offsets = new Float64Array(count + 1);
  const estimate = ratios.get(0) ?? Math.SQRT2;
  for (let i = 0; i < count; i++) {
    offsets[i + 1] = offsets[i] + Math.max(96, viewportHeight / 3, Math.min(16384, width * (ratios.get(i) ?? estimate))) + 12;
  }
  function indexAt(y: number) {
    let lo = 0, hi = count;
    while (hi - lo > 1) {
      const mid = (lo + hi) >>> 1;
      if (offsets[mid] <= y) lo = mid;
      else hi = mid;
    }
    return lo;
  }
  return {
    height: offsets[count],
    top: (index: number) => offsets[index],
    indexAt,
    range(y: number, height: number) {
      const first = Math.max(0, indexAt(y) - 1);
      const last = Math.min(count - 1, indexAt(y + height) + 1);
      return Array.from({ length: last - first + 1 }, (_, i) => first + i);
    },
  };
}
