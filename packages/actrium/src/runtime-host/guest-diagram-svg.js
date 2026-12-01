const { parse: parseSvg, SvgAst } = require('react-native-svg/src/xml');

function stripImages(node) {
  const children = node.children.flatMap((child) => {
    if (typeof child === 'string') return [child];
    if (child.tag === 'image' || child.tag === 'feImage') return [];
    return [stripImages(child)];
  });
  return { ...node, children };
}

function parse(svg, middleware) {
  return parseSvg(svg, (root) => {
    // Image elements in engine output could load resources through the host.
    const safeRoot = stripImages(root);
    return middleware?.(safeRoot) ?? safeRoot;
  });
}

module.exports = { parse, SvgAst };
