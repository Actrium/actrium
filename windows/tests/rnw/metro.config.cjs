const path = require('node:path');

const root = path.resolve(__dirname, '../../..');
const shared = require(path.join(root, 'packages/actrium/metro.config.js'));
const graphviz = path.join(root, 'windows/rnw/guest-graphviz-native.js');
const modules = path.resolve(process.cwd(), 'node_modules');
const { getDefaultConfig, mergeConfig } = require(require.resolve('@react-native/metro-config', {
  paths: [process.cwd()],
}));
const defaults = getDefaultConfig(shared.projectRoot);

module.exports = mergeConfig(defaults, {
  projectRoot: shared.projectRoot,
  watchFolders: [...shared.watchFolders, modules, path.join(root, 'windows', 'rnw')],
  resolver: {
    ...shared.resolver,
    platforms: [...defaults.resolver.platforms, 'windows'],
    nodeModulesPaths: [modules, ...shared.resolver.nodeModulesPaths],
    resolveRequest(context, name, platform) {
      if (platform === 'windows' && (name === 'react' || name.startsWith('react/'))) {
        return { type: 'sourceFile', filePath: require.resolve(name, { paths: [modules] }) };
      }
      if (platform === 'windows' && name === 'react-native' &&
          /[/\\]@goaskaway[/\\]supramark-rn[/\\]src[/\\]/.test(context.originModulePath)) {
        return { type: 'sourceFile', filePath: path.join(root, 'windows/rnw/guest-supramark-native.js') };
      }
      if (platform === 'windows' && (name === 'react-native' || name.startsWith('react-native/'))) {
        return context.resolveRequest(context, name.replace(/^react-native/, 'react-native-windows'), platform);
      }
      if (platform === 'windows' && name === './guest-markdown-renderer') {
        return { type: 'sourceFile', filePath: path.join(root, 'windows/rnw/GuestSupramark.jsx') };
      }
      if (platform === 'windows' && name === '@goaskaway/supramark-core') {
        return context.resolveRequest(context, '@goaskaway/supramark-core/rn', platform);
      }
      if (platform === 'windows' && name === '@goaskaway/graphviz-anywhere-rn' && context.originModulePath !== graphviz) {
        return { type: 'sourceFile', filePath: graphviz };
      }
      if (platform === 'windows' && (name === 'react-native-svg' || name === 'react-native-svg/lib/commonjs/xml')) {
        return { type: 'sourceFile', filePath: path.join(shared.projectRoot, 'src/runtime-host/guest-diagram-svg.js') };
      }
      if (platform === 'windows' && name === './guest-svg-renderer') {
        return { type: 'sourceFile', filePath: path.join(root, 'windows/rnw/GuestSvg.tsx') };
      }
      return shared.resolver.resolveRequest(context, name, platform);
    },
  },
});
