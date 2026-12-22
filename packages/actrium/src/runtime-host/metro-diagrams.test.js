import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { compileFunction } from 'node:vm';
import shared from '../../metro.config.js';
import windows from '../../../../windows/tests/rnw/metro.config.cjs';

// Runtime tests install the shared RN dependencies without the separate Android Yarn tree.
function loadAndroidConfig() {
  const filename = require.resolve('../../../../android/metro.config.js');
  const androidRequire = createRequire(filename);
  const runtimeRequire = createRequire(import.meta.path);
  const load = name => name.startsWith('.') ? androidRequire(name) : runtimeRequire(name);
  load.resolve = name => runtimeRequire.resolve(name, {
    paths: [import.meta.dir, runtimeRequire.resolve('react-native/package.json')],
  });
  const config = { exports: {} };
  compileFunction(readFileSync(filename, 'utf8'), ['require', 'module', '__dirname'], { filename })(
    load, config, dirname(filename),
  );
  return config.exports;
}

const modules = [
  ['react-native-svg', 'guest-diagram-svg.js'],
  ['react-native-svg/lib/commonjs/xml', 'guest-diagram-svg.js'],
  ['@goaskaway/graphviz-anywhere-rn', 'guest-graphviz-native.js'],
  ['vega-loader', 'shims/vega-loader.js'],
];

const hosts = [['macos', shared], ['ios', shared], ['android', loadAndroidConfig()], ['windows', windows]];

test.each(hosts)('%s Metro routes diagram imports through the shared guards', (platform, config) => {
  const fallback = { type: 'empty' };
  const resolve = (name, originModulePath = 'renderer.js') =>
    config.resolver.resolveRequest({ originModulePath, resolveRequest: () => fallback }, name, platform);

  for (const [name, file] of modules) {
    const filePath = join(import.meta.dir, file);
    expect(resolve(name)).toEqual({ type: 'sourceFile', filePath });
    expect(resolve(name, filePath)).toBe(fallback);
  }
  expect(resolve('react-native-svg/src/index')).toBe(fallback);
  expect(resolve('unrelated-module')).toBe(fallback);
});

test('does not change resolution outside the four native hosts', () => {
  const context = { resolveRequest: () => ({ type: 'empty' }) };
  for (const [name] of modules) {
    expect(shared.resolver.resolveRequest(context, name, 'web')).toEqual({ type: 'empty' });
  }
});
