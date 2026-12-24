const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {createRequire} = require('node:module');

// node windows/tests/rnw/Test-HistoryRows.cjs target/windows-rnw-helper-0.81.4
const local = createRequire(path.resolve(process.argv[2], 'package.json'));
const babel = local('@babel/core');
const base = path.dirname(local.resolve('@react-native/virtualized-lists'));
function compile(source) {
  return babel.transformSync(source, {
    filename: 'VirtualizedList.js',
    presets: [local.resolve('@react-native/babel-preset')],
    configFile: false,
    babelrc: false,
  }).code;
}
const read = name => fs.readFileSync(path.join(base, 'Lists', name + '.js'), 'utf8');
const list = read('VirtualizedList');
// Isolate RN's static render policy and real CellRenderMask from the native UI.
const start = list.indexOf('  static _createRenderMask(');
const end = list.indexOf('  _adjustCellsAroundViewport(', start);
assert.ok(start >= 0 && end > start, 'Expected the RN 0.81 render mask methods');
const methods = list.slice(start, end);
const policy = compile(read('CellRenderMask') + '\nclass VirtualizedList {\n' + methods + '\n}');
const List = new Function('require', 'exports', 'initialNumToRenderOrDefault',
  policy + '\nreturn VirtualizedList;')(local, {}, n => n ?? 10);

function mounted(count, first, last, overrides) {
  const props = {getItemCount: () => count, nativeID: 'keel-history',
    initialNumToRender: 12, initialScrollIndex: 88, ...overrides};
  return List._createRenderMask(props, {first, last}).enumerateRegions()
    .filter(region => !region.isSpacer).map(region => [region.first, region.last]);
}

assert.deepEqual(mounted(100, 95, 99), [[88, 99]]);
assert.deepEqual(mounted(100, 5, 8), [[5, 8], [88, 99]]);
assert.deepEqual(mounted(101, 5, 8), [[5, 8], [89, 100]]);
assert.deepEqual(mounted(3, 2, 2), [[0, 2]]);
assert.deepEqual(mounted(100, 5, 8, {initialNumToRender: 2}), [[5, 8], [98, 99]]);
assert.deepEqual(mounted(100, 5, 8, {initialNumToRender: 0}), [[5, 8]]);
assert.deepEqual(mounted(100, 5, 8, {initialScrollIndex: 0}), [[5, 8], [88, 99]]);
assert.deepEqual(mounted(0, 0, -1), []);
assert.deepEqual(mounted(100, 5, 8, {nativeID: undefined}), [[5, 8]]);
assert.deepEqual(mounted(100, 80, 85, {nativeID: undefined, initialScrollIndex: 0}), [[0, 11], [80, 85]]);
console.log('Windows history render mask passed.');
