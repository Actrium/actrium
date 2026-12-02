// Target the pinned RN entry directly so Metro registers one set of Fabric components.
import { parse as parseSvg } from 'react-native-svg/src/index';

export * from 'react-native-svg/src/index';
export { default } from 'react-native-svg/src/index';

function stripImages(node) {
  const children = node.children.flatMap((child) => {
    if (typeof child === 'string') return [child];
    if (child.tag === 'image' || child.tag === 'feImage') return [];
    return [stripImages(child)];
  });
  return { ...node, children };
}

export function parse(svg, middleware) {
  return parseSvg(svg, (root) => {
    // Image elements in engine output could load resources through the host.
    const safeRoot = stripImages(root);
    return middleware?.(safeRoot) ?? safeRoot;
  });
}
