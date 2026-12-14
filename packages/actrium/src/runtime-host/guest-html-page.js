import { useMemo } from 'react';

export function useHtmlPageHandler(callback) {
  return useMemo(() => {
    if (typeof callback !== 'function') return undefined;
    return async (node) => {
      const { data, params } = node ?? {};
      if (typeof data?.html !== 'string') {
        console.warn('[Supramark] Invalid HTML page body.');
        return;
      }
      const title = typeof data.title === 'string' && data.title
        ? data.title
        : typeof params === 'string' ? params : '';
      try {
        await callback({ title, html: data.html });
      } catch {
        // Guest errors can contain private page content.
        console.warn('[Supramark] Guest HTML page callback failed.');
      }
    };
  }, [callback]);
}
