// The synchronous parser's public result is also the identity in the diagram cache.
// Do not retain the AST or serialize the React tree back to XML on each mount.
const sources = new WeakMap();

export function rememberDiagram(ast, xml) {
  if (!ast || ast.tag !== 'svg' || typeof xml !== 'string' || xml.length > 1024 * 1024) return;
  // Keep dynamic or non-portable content on the guarded vector implementation.
  if (/filter\s*[:=]/i.test(xml) || /<(?:[\w.-]+:)?(?:image|feImage|foreignObject|animate\w*|set|pattern|script|style|a)\b|<!\[CDATA\[|&nbsp;|\bon\w+\s*=/i.test(xml)) return;
  sources.set(ast, xml);
}

export function diagramSource(ast) {
  return sources.get(ast);
}
