import { build } from 'esbuild';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = dirname(fileURLToPath(import.meta.url));
const result = await build({
  absWorkingDir: root,
  entryPoints: ['editor.js'],
  bundle: true,
  globalName: 'ActriumEditor',
  write: false,
  minify: true,
  metafile: true,
});

const packages = new Set(Object.keys(result.metafile.inputs)
  .map(path => /.*node_modules\/((?:@[^/]+\/)?[^/]+)/.exec(path)?.[0])
  .filter(Boolean));
const notices = [...packages].map(path => readFileSync(join(root, path, 'LICENSE'), 'utf8'));
writeFileSync(process.argv[2], result.outputFiles[0].text + '\n/*!\n' + notices.join('\n') + '\n*/\n');
