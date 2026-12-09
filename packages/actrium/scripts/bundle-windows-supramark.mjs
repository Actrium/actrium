import { cp } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';
import wasm from 'vite-plugin-wasm';

const [output] = process.argv.slice(2);
if (!output) throw new Error('Pass the output directory for the Windows SupraMark runtime.');

const coreEntry = import.meta.resolve('@goaskaway/supramark-core');
const supramarkCore = dirname(fileURLToPath(coreEntry));
const coreRequire = createRequire(coreEntry);

await build({
  configFile: false,
  root: fileURLToPath(new URL('../src/runtime-host/guest-supramark-web', import.meta.url)),
  base: './',
  plugins: [wasm()],
  resolve: { alias: { '@goaskaway/supramark-markdown-web': coreRequire.resolve('@goaskaway/supramark-markdown-web') } },
  build: {
    outDir: resolve(output), emptyOutDir: true, target: 'esnext',
    license: { fileName: 'THIRD-PARTY-LICENSES.md' },
  },
});

await cp(resolve(supramarkCore, '../LICENSES'), resolve(output, 'LICENSES'), { recursive: true });
