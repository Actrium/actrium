import { cp } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';
import wasm from 'vite-plugin-wasm';

const [output] = process.argv.slice(2);
if (!output) throw new Error('Pass the output directory for the Windows diagram assets.');

const supramarkRn = dirname(fileURLToPath(import.meta.resolve('@goaskaway/supramark-rn')));
const supramarkCore = dirname(fileURLToPath(import.meta.resolve('@goaskaway/supramark-core')));

await build({
  configFile: false,
  root: fileURLToPath(new URL('../src/runtime-host/guest-diagrams-web', import.meta.url)),
  base: './',
  plugins: [wasm()],
  // Reuse the pinned RN renderer's SVG preprocessing without importing React Native in the WebView.
  resolve: { alias: { 'supramark-svg-normalizer': resolve(supramarkRn, 'svgUtils.ts') } },
  build: {
    outDir: resolve(output), emptyOutDir: true, target: 'esnext',
    license: { fileName: 'THIRD-PARTY-LICENSES.md' },
  },
});

await cp(resolve(supramarkCore, '../LICENSES'), resolve(output, 'LICENSES'), { recursive: true });
