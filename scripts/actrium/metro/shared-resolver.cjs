const path = require('node:path');

const runtime = path.resolve(__dirname, '../../../packages/actrium/src/runtime-host');
const svg = path.join(runtime, 'guest-diagram-svg.js');
const graphviz = path.join(runtime, 'guest-graphviz-native.js');
const vega = path.join(runtime, 'shims/vega-loader.js');

function resolveDiagramModule(name, platform, originModulePath) {
  let filePath;
  if (name === 'react-native-svg' || name === 'react-native-svg/lib/commonjs/xml') {
    if (['macos', 'ios', 'windows'].includes(platform)) filePath = svg;
  } else if (name === '@goaskaway/graphviz-anywhere-rn' && platform === 'windows') {
    filePath = graphviz;
  } else if (name === 'vega-loader' && (platform === 'macos' || platform === 'windows')) {
    filePath = vega;
  }
  // The guards must resolve their own imports to the underlying library.
  if (filePath && originModulePath !== filePath) return { type: 'sourceFile', filePath };
}

module.exports = { resolveDiagramModule };
