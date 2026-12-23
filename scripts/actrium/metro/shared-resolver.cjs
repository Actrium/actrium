const path = require('node:path');

const runtime = path.resolve(__dirname, '../../../packages/actrium/src/runtime-host');
const svg = path.join(runtime, 'guest-diagram-svg.js');
const guards = new Map([
  ['react-native-svg', svg],
  ['react-native-svg/lib/commonjs/xml', svg],
  ['@goaskaway/graphviz-anywhere-rn', path.join(runtime, 'guest-graphviz-native.js')],
  ['vega-loader', path.join(runtime, 'shims/vega-loader.js')],
]);

function resolveDiagramModule(name, platform, originModulePath) {
  const filePath = guards.get(name);
  // Let each guard load its underlying library without redirecting it back to itself.
  if (!filePath || originModulePath === filePath) return;
  if (['macos', 'ios', 'android', 'windows'].includes(platform)) {
    return { type: 'sourceFile', filePath };
  }
}

module.exports = { resolveDiagramModule };
