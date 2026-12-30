import { expect, mock, test } from 'bun:test';
import React, { act } from 'react';
import { create } from 'react-test-renderer';

mock.module('react-native', () => ({
  Platform: { OS: 'macos' },
  requireNativeComponent: name => name,
  Image: 'image', View: 'view', PixelRatio: { get: () => 2 },
}));

const { DiagramBitmap } = await import('./diagram-bitmap');

test('static diagrams use native drawing and retain vector fallback across source changes', async () => {
  const previous = globalThis.IS_REACT_ACT_ENVIRONMENT;
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const svg = '<svg viewBox="0 0 4 4"><rect/></svg>';
  const draw = xml => (
    <DiagramBitmap xml={xml} align={2}>
      {React.createElement('vector')}
    </DiagramBitmap>
  );
  let tree;
  try {
    await act(async () => { tree = create(draw(svg)); });
    const view = tree.root.findByType('ActriumSvg');
    expect(view.props.align).toBe(2);
    expect(view.props.xml).toBe(svg);
    await act(async () => { view.props.onRasterError(); });
    expect(tree.root.findAllByType('vector')).toHaveLength(1);
    await act(async () => { tree.update(draw(svg.replace('rect', 'circle'))); });
    expect(tree.root.findAllByType('ActriumSvg')).toHaveLength(1);
  } finally {
    await act(async () => { tree?.unmount(); });
    globalThis.IS_REACT_ACT_ENVIRONMENT = previous;
  }
});
