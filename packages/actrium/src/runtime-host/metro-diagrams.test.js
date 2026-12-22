import { expect, test } from 'bun:test';
import { join } from 'node:path';
import { resolveDiagramModule } from '../../../../scripts/actrium/metro/shared-resolver.cjs';

const modules = [
  ['react-native-svg', 'guest-diagram-svg.js'],
  ['react-native-svg/lib/commonjs/xml', 'guest-diagram-svg.js'],
  ['@goaskaway/graphviz-anywhere-rn', 'guest-graphviz-native.js'],
  ['vega-loader', 'shims/vega-loader.js'],
];

test.each(['macos', 'ios', 'android', 'windows'])('%s routes diagram imports through the shared guards', platform => {
  for (const [name, file] of modules) {
    const filePath = join(import.meta.dir, file);
    expect(resolveDiagramModule(name, platform, 'renderer.js')).toEqual({ type: 'sourceFile', filePath });
    expect(resolveDiagramModule(name, platform, filePath)).toBeUndefined();
  }
  expect(resolveDiagramModule('react-native-svg/src/index', platform, 'guest-diagram-svg.js')).toBeUndefined();
  expect(resolveDiagramModule('react-native', platform, 'renderer.js')).toBeUndefined();
});

test('does not change resolution outside the four native hosts', () => {
  for (const [name] of modules) {
    expect(resolveDiagramModule(name, 'web', 'renderer.js')).toBeUndefined();
  }
});
