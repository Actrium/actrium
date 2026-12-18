import { expect, test } from 'bun:test';
import { readFileSync, realpathSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { resolver } from '../../metro.config.js';

test.each(['macos', 'ios'])('%s Metro resolves one React matching the native renderer', platform => {
  const resolve = name => realpathSync(resolver.resolveRequest({}, name, platform).filePath);
  const react = dirname(resolve('react'));
  const native = dirname(resolve('react-native'));
  const { version } = JSON.parse(readFileSync(join(react, 'package.json'), 'utf8'));
  for (const runtime of ['react/jsx-runtime', 'react/jsx-dev-runtime']) {
    expect(dirname(resolve(runtime))).toBe(react);
  }
  for (const mode of ['dev', 'prod']) {
    const file = join(native, 'Libraries/Renderer/implementations', `ReactNativeRenderer-${mode}.js`);
    const source = readFileSync(file, 'utf8');
    expect(source.match(/"([^"]+)" !== isomorphicReactPackageVersion/)?.[1]).toBe(version);
  }
});
