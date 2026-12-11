const fs = require('fs');
const path = require('path');
const { getDefaultConfig, mergeConfig } = require('@react-native/metro-config');

const projectRoot = __dirname;
const workspaceRoot = path.resolve(projectRoot, '../..');
const workspacePackagesRoot = path.resolve(projectRoot, '..');
const workspaceNodeModules = path.resolve(workspaceRoot, 'node_modules');
const projectNodeModules = path.resolve(projectRoot, 'node_modules');
const keelRoot = path.resolve(workspacePackagesRoot, 'keel');
const appSdkRoot = path.resolve(workspacePackagesRoot, 'actrium-app-sdk');
const tslibShimPath = path.resolve(projectRoot, 'src/runtime-host/shims/tslib.js');
const vegaLoaderShimPath = path.resolve(projectRoot, 'src/runtime-host/shims/vega-loader.js');
const reactNativeMetroConfigRoot = path.dirname(
  require.resolve('@react-native/metro-config/package.json'),
);
const asyncRequireModulePath = require.resolve(
  'metro-runtime/src/modules/asyncRequire',
  { paths: [reactNativeMetroConfigRoot] },
);

const existingDirs = (paths) =>
  Array.from(new Set(paths)).filter((candidate) => fs.existsSync(candidate));

const resolveWithDefault = (context, moduleName, platform) =>
  context.resolveRequest(context, moduleName, platform);

// The native Supramark renderer and its SVG backend are linked on both Apple
// shells. iOS is gated on the staging manifest written by
// ios/Scripts/install-supramark-ios-local.sh: the published @goaskaway
// packages ship no iOS binaries, so an unstaged install must keep resolving
// to the "unavailable" fallback. Every manifest line is re-verified here
// (podspec sha256, xcframework presence), so a dependency reinstall that
// replaces a staged package disables the renderer again even when the marker
// file itself survives. The Podfile applies the same verification.
const crypto = require('crypto');
const supramarkIosStagingMarker = path.join(projectNodeModules, '.supramark-ios-staged');
const supramarkIosPackages = path.join(projectNodeModules, '@goaskaway');
const supramarkIosStagingValid = () => {
  let lines;
  try {
    lines = fs.readFileSync(supramarkIosStagingMarker, 'utf8')
      .split('\n').map((line) => line.trim()).filter(Boolean);
  } catch {
    return false;
  }
  if (lines.length === 0) return false;
  return lines.every((line) => {
    if (/^D\s+/.test(line)) {
      return fs.existsSync(path.join(supramarkIosPackages, line.replace(/^D\s+/, '')));
    }
    const [hash, ...rest] = line.split(/\s+/);
    const file = path.join(supramarkIosPackages, rest.join(' '));
    if (!hash || rest.length === 0 || !fs.existsSync(file)) return false;
    return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex') === hash;
  });
};
const usesSupramarkRenderer = (platform) =>
  platform === 'macos' || (platform === 'ios' && supramarkIosStagingValid());

const defaultConfig = getDefaultConfig(projectRoot);
const customConfig = {
  projectRoot,
  watchFolders: existingDirs([
    keelRoot,
    appSdkRoot,
    workspaceNodeModules,
  ]),
  serializer: {
    getModulesRunBeforeMainModule: () => [],
  },
  transformer: {
    asyncRequireModulePath,
  },
  resolver: {
    unstable_enableSymlinks: true,
    unstable_enablePackageExports: true,
    nodeModulesPaths: [projectNodeModules, workspaceNodeModules],
    blockList: [
      new RegExp(`${keelRoot}/node_modules/.*`),
      new RegExp(`${appSdkRoot}/node_modules/.*`),
    ],
    extraNodeModules: {
      react: path.resolve(projectNodeModules, 'react'),
      'react-native': path.resolve(projectNodeModules, 'react-native'),
      'react-reconciler': path.resolve(projectNodeModules, 'react-reconciler'),
    },
    resolveRequest: (context, moduleName, platform) => {
      // RN has no DOM Worker and Metro's iOS/Android transform rejects the
      // `import.meta` these modules use to locate their worker entry; the v1
      // guest pipeline never uses them, so swap in a loud stub.
      if (
        (platform === 'ios' || platform === 'android') &&
        /native-guest\/(native-compute-pool|native-worker-view)$/.test(moduleName)
      ) {
        return {
          type: 'sourceFile',
          filePath: path.join(projectRoot, 'src/runtime-host/shims/keel-native-workers.stub.js'),
        };
      }
      // Match the module name first: the staging validation below is
      // synchronous filesystem work and must only run for these renderer
      // aliases, never for unrelated imports.
      if (moduleName === './guest-svg-renderer' && usesSupramarkRenderer(platform)) {
        return {
          type: 'sourceFile',
          filePath: path.join(projectRoot, 'src/runtime-host/guest-svg-renderer.rnsvg.js'),
        };
      }
      if ((
        moduleName === 'react-native-svg' || moduleName === 'react-native-svg/lib/commonjs/xml'
      ) && usesSupramarkRenderer(platform)) {
        return { type: 'sourceFile', filePath: path.join(projectRoot, 'src/runtime-host/guest-diagram-svg.js') };
      }
      if (moduleName === './guest-markdown-renderer' && usesSupramarkRenderer(platform)) {
        return {
          type: 'sourceFile',
          filePath: path.join(projectRoot, 'src/runtime-host/guest-markdown-renderer.supramark.js'),
        };
      }

      if (moduleName === '@babel/runtime' || moduleName.startsWith('@babel/runtime/')) {
        return {
          type: 'sourceFile',
          filePath: require.resolve(moduleName, { paths: [projectRoot] }),
        };
      }

      if (
        platform === 'macos' &&
        (moduleName === 'react-native' || moduleName.startsWith('react-native/'))
      ) {
        const redirected =
          moduleName === 'react-native'
            ? 'react-native-macos'
            : `react-native-macos${moduleName.slice('react-native'.length)}`;
        return {
          type: 'sourceFile',
          filePath: require.resolve(redirected, { paths: [projectRoot] }),
        };
      }

      if (
        (platform === 'ios' || platform === 'android') &&
        moduleName === 'react-native'
      ) {
        return {
          type: 'sourceFile',
          filePath: path.resolve(projectNodeModules, 'react-native/index.js'),
        };
      }

      const localModules = {
        keel: path.resolve(keelRoot, 'src/host/index.ts'),
        'keel/contract': path.resolve(keelRoot, 'src/contract/index.ts'),
        'keel/host': path.resolve(keelRoot, 'src/host/index.ts'),
        'keel/host/preset': path.resolve(keelRoot, 'src/host/preset/index.ts'),
        'keel/v1': path.resolve(keelRoot, 'src/v1.ts'),
        askit: path.resolve(appSdkRoot, 'src/index.host.ts'),
        'askit/core': path.resolve(appSdkRoot, 'src/core/index.ts'),
        'askit/contracts': path.resolve(appSdkRoot, 'src/contracts/index.ts'),
      };
      if (localModules[moduleName]) {
        return { type: 'sourceFile', filePath: localModules[moduleName] };
      }

      const singletonModules = {
        react: 'react/index.js',
        'react/jsx-runtime': 'react/jsx-runtime.js',
        'react/jsx-dev-runtime': 'react/jsx-dev-runtime.js',
        'react-reconciler': 'react-reconciler/index.js',
      };
      if (singletonModules[moduleName]) {
        return {
          type: 'sourceFile',
          filePath: path.resolve(projectNodeModules, singletonModules[moduleName]),
        };
      }

      if (moduleName === 'tslib' && context.originModulePath !== tslibShimPath) {
        return { type: 'sourceFile', filePath: tslibShimPath };
      }
      if ((platform === 'macos' || platform === 'windows') && moduleName === 'vega-loader' &&
          context.originModulePath !== vegaLoaderShimPath) {
        return { type: 'sourceFile', filePath: vegaLoaderShimPath };
      }

      return resolveWithDefault(context, moduleName, platform);
    },
    sourceExts: ['ts', 'tsx', 'js', 'jsx', 'json', 'mjs', 'cjs'],
  },
};

module.exports = mergeConfig(defaultConfig, customConfig);
