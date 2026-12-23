const fs = require('fs');
const path = require('path');
const { getDefaultConfig, mergeConfig } = require('@react-native/metro-config');
const { resolveDiagramModule } = require('../scripts/actrium/metro/shared-resolver.cjs');

const projectRoot = __dirname;
const workspaceRoot = path.resolve(projectRoot, '..');
const workspacePackagesRoot = path.resolve(workspaceRoot, 'packages');
const workspaceNodeModules = path.resolve(workspaceRoot, 'node_modules');
const projectNodeModules = path.resolve(projectRoot, 'node_modules');
const runtimeRoot = path.resolve(workspacePackagesRoot, 'actrium');
const keelRoot = path.resolve(workspacePackagesRoot, 'keel');
const appSdkRoot = path.resolve(workspacePackagesRoot, 'actrium-app-sdk');
const runtimeShimsDir = path.resolve(runtimeRoot, 'src/runtime-host/shims');

const existingDirs = (paths) =>
  Array.from(new Set(paths)).filter((candidate) => fs.existsSync(candidate));
const resolveFromProject = (moduleName) =>
  require.resolve(moduleName, { paths: [projectRoot] });
const defaultResolve = (context, moduleName, platform) =>
  context.resolveRequest(context, moduleName, platform);

const defaultConfig = getDefaultConfig(projectRoot);
defaultConfig.resolver.sourceExts = [
  ...defaultConfig.resolver.sourceExts,
  'ts',
];

const config = {
  watchFolders: existingDirs([
    runtimeRoot,
    keelRoot,
    appSdkRoot,
    workspaceNodeModules,
  ]),
  resolver: {
    unstable_enableSymlinks: true,
    unstable_enablePackageExports: true,
    nodeModulesPaths: [workspaceNodeModules, projectNodeModules],
    blockList: [
      new RegExp(`${runtimeRoot}/node_modules/.*`),
      new RegExp(`${keelRoot}/node_modules/.*`),
      new RegExp(`${appSdkRoot}/node_modules/.*`),
    ],
    extraNodeModules: {
      react: path.dirname(resolveFromProject('react/package.json')),
      'react-native': path.dirname(resolveFromProject('react-native/package.json')),
      'react-reconciler': path.dirname(
        resolveFromProject('react-reconciler/package.json'),
      ),
      scheduler: path.dirname(resolveFromProject('scheduler/package.json')),
    },
    resolveRequest: (context, moduleName, platform) => {
      if (
        moduleName === 'react' ||
        moduleName === 'react/jsx-runtime' ||
        moduleName === 'react/jsx-dev-runtime' ||
        moduleName === 'react-native' ||
        moduleName === 'react-reconciler' ||
        moduleName === 'scheduler' ||
        moduleName === '@babel/runtime' ||
        moduleName.startsWith('@babel/runtime/')
      ) {
        return { type: 'sourceFile', filePath: resolveFromProject(moduleName) };
      }

      const diagram = resolveDiagramModule(moduleName, platform, context.originModulePath);
      if (diagram) return diagram;

      const localModules = {
        keel: path.resolve(keelRoot, 'src/host/index.ts'),
        'keel/guest': path.resolve(keelRoot, 'src/guest/index.ts'),
        'keel/host/preset': path.resolve(keelRoot, 'src/host/preset/index.ts'),
        askit: path.resolve(appSdkRoot, 'src/index.host.ts'),
        'askit/core': path.resolve(appSdkRoot, 'src/core/index.ts'),
        'askit/contracts': path.resolve(appSdkRoot, 'src/contracts/index.ts'),
      };
      if (localModules[moduleName]) {
        return { type: 'sourceFile', filePath: localModules[moduleName] };
      }

      if (moduleName === 'tslib') {
        return {
          type: 'sourceFile',
          filePath: path.resolve(runtimeShimsDir, 'tslib.js'),
        };
      }

      // Keel's native-guest hosts create DOM Workers through
      // `new URL(..., import.meta.url)`. React Native has no Worker and Hermes
      // rejects `import.meta`, so replace both entry points with the shared
      // loud-failure stub the runtime Metro config uses for Apple shells.
      if (
        /native-guest\/(native-compute-pool|native-worker-view)$/.test(moduleName)
      ) {
        return {
          type: 'sourceFile',
          filePath: path.resolve(
            runtimeShimsDir,
            'keel-native-workers.stub.js',
          ),
        };
      }

      // pnpm resolves @goaskaway/supramark-engines into multiple peer variants
      // (one per peer context). Metro bundles each variant separately, which
      // splits the registerNativeEngineAdapter registry: d2/mermaid/plantuml
      // register into one instance while supramark-rn's DiagramNode reads from
      // another, so native diagram adapters are never found. Pin every
      // supramark-engines import to the single project-level instance.
      if (
        moduleName === '@goaskaway/supramark-engines' ||
        moduleName.startsWith('@goaskaway/supramark-engines/')
      ) {
        return {
          type: 'sourceFile',
          filePath: resolveFromProject(moduleName),
        };
      }

      return defaultResolve(context, moduleName, platform);
    },
  },
};

module.exports = mergeConfig(defaultConfig, config);
