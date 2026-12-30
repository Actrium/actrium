// Target the pinned RN entry directly so Metro registers one set of Fabric components.
import React from 'react';
import { parse as parseSvg, SvgAst as Vector } from 'react-native-svg/src/index';
import { diagramSource, rememberDiagram } from './static-diagram';

export * from 'react-native-svg/src/index';
export { default } from 'react-native-svg/src/index';

function stripImages(node, state) {
  const children = node.children.flatMap((child) => {
    if (typeof child === 'string') return [child];
    if (child.tag === 'image' || child.tag === 'feImage') {
      state.stripped = true;
      return [];
    }
    return [stripImages(child, state)];
  });
  return { ...node, children };
}

export function parse(svg, middleware) {
  const state = { stripped: false };
  const ast = parseSvg(svg, (root) => {
    // Image elements in engine output could load resources through the host.
    const safeRoot = stripImages(root, state);
    return middleware?.(safeRoot) ?? safeRoot;
  });
  if (!state.stripped && middleware) rememberDiagram(ast, svg);
  return ast;
}

const positions = ['xMinYMid meet', 'xMidYMid meet', 'xMaxYMid meet'];

export function SvgAst(props) {
  const { ast, override } = props;
  const xml = diagramSource(ast);
  const align = positions.indexOf(override?.preserveAspectRatio);
  const vector = React.createElement(Vector, props);
  if (!xml || align < 0 || override.width !== '100%' || override.height !== '100%') return vector;
  // A caller supplying paint, handlers or a different layout needs SVG semantics.
  if (Object.keys(override).length !== 3 || Object.keys(props).length !== 2) return vector;
  const { DiagramBitmap } = require('./diagram-bitmap');
  return React.createElement(DiagramBitmap, { xml, align }, vector);
}
