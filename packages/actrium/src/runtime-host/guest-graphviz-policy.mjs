const fileAttributes = new Set(['image', 'shapefile']);

function* readTokens(source) {
  const tokens = /(?<comment>\/\*[\s\S]*?\*\/|(?:\/\/|#)[^\n]*)|(?<quoted>"(?:[^"\\]|\\[\s\S])*")|(?<html><)|(?<name>[a-z_\x80-\uffff][a-z0-9_\x80-\uffff]*)|(?<symbol>\S)/gi;
  for (let match = tokens.exec(source); match; match = tokens.exec(source)) {
    const { comment, quoted, html, name, symbol } = match.groups;
    if (comment) continue;
    if (html) {
      // DOT counts nested angle brackets in HTML strings.
      let depth = 1;
      const start = tokens.lastIndex;
      while (depth > 0 && tokens.lastIndex < source.length) {
        const char = source[tokens.lastIndex++];
        if (char === '<') depth++;
        if (char === '>') depth--;
      }
      yield { quoted: true, html: true, value: source.slice(start, tokens.lastIndex - 1) };
    } else if (quoted) {
      const value = quoted.slice(1, -1).replace(/\\(?:\\|"|\r?\n)/g, (escape) =>
        escape.endsWith('\n') ? '' : escape === '\\"' ? '"' : escape);
      yield { quoted: true, value };
    } else {
      yield { symbol, value: name };
    }
  }
}

function* readAtoms(source) {
  const tokens = readTokens(source);
  let next = tokens.next();
  while (!next.done) {
    const atom = next.value;
    next = tokens.next();
    while (atom.quoted && next.value?.symbol === '+') {
      next = tokens.next();
      if (!next.value?.quoted) break;
      atom.value += next.value.value;
      atom.html ||= next.value.html;
      next = tokens.next();
    }
    yield atom;
  }
}

export function assertOfflineGraphviz(source) {
  let previous;
  let fileValue = false;
  for (const atom of readAtoms(source)) {
    if ((fileValue && atom.value !== '') || (atom.html && /<img\b/i.test(atom.value))) {
      throw new Error('Guest Graphviz diagrams cannot load external files.');
    }
    fileValue = atom.symbol === '=' && fileAttributes.has(previous?.value?.toLowerCase());
    previous = atom;
  }
}
