const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {createRequire} = require('node:module');

// This patch only covers older Keel bundles that mark a VirtualizedList as keel-history.
// Current Windows history uses ScrollView and is tested in windows-history.test.tsx.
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

// A long reply can consume the entire viewport window. The last two
// exchanges before the tail must stay mounted on the way up and back.
for (const [first, last] of [[4, 15], [13, 15], [3, 3], [0, 1], [13, 15]]) {
  assert.deepEqual(mounted(16, first, last, {initialScrollIndex: 4}), [[0, 15]]);
}
assert.deepEqual(mounted(100, 95, 99), [[82, 99]]);
assert.deepEqual(mounted(100, 45, 45), [[39, 51], [88, 99]]);
assert.deepEqual(mounted(100, 5, 8), [[0, 14], [88, 99]]);
assert.deepEqual(mounted(101, 5, 8), [[0, 14], [89, 100]]);
assert.deepEqual(mounted(3, 2, 2), [[0, 2]]);
assert.deepEqual(mounted(100, 5, 8, {initialNumToRender: 2}), [[4, 9], [98, 99]]);
assert.deepEqual(mounted(100, 5, 8, {initialNumToRender: 0}), [[5, 8]]);
assert.deepEqual(mounted(100, 5, 8, {initialScrollIndex: 0}), [[0, 14], [88, 99]]);
assert.deepEqual(mounted(0, 0, -1), []);
assert.deepEqual(mounted(100, 5, 8, {nativeID: undefined}), [[5, 8]]);
assert.deepEqual(mounted(100, 80, 85, {nativeID: undefined, initialScrollIndex: 0}), [[0, 11], [80, 85]]);

// Sweeping across a large history must not accumulate every visited cell.
for (let index = 0; index < 1000; index++) {
  const regions = mounted(1000, index, index, {initialScrollIndex: 988});
  assert.ok(regions.some(([first, last]) =>
    first <= Math.max(0, index - 6) && last >= Math.min(999, index + 6)));
  assert.ok(regions.some(([first, last]) => first <= 988 && last === 999));
  assert.ok(regions.reduce((total, [first, last]) => total + last - first + 1, 0) <= 25);
}
console.log('Windows history render mask passed.');
