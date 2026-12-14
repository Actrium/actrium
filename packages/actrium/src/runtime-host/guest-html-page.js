export function htmlPageHandler(callback) {
  if (typeof callback !== 'function') return undefined;
  return ({ data, params }) => {
    if (typeof data?.html !== 'string') throw new TypeError('Invalid Supramark HTML page body.');
    const title = typeof data.title === 'string' && data.title
      ? data.title
      : typeof params === 'string' ? params : '';
    return callback({ title, html: data.html });
  };
}
