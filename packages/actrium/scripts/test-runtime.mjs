import { Glob, spawnSync } from 'bun';

const config = ['--tsconfig-override', 'tsconfig.test.json'];
const help = spawnSync([process.execPath, 'test', '--help']);
if (help.exitCode !== 0) throw new Error(help.stderr.toString());

function test(...args) {
  const result = spawnSync([process.execPath, 'test', ...config, ...args], {
    stdout: 'inherit',
    stderr: 'inherit',
  });
  if (!result.success) process.exit(result.exitCode || 1);
}

if (help.stdout.toString().includes('--isolate')) {
  test('--isolate', 'src/runtime-host');
} else {
  // Older Bun versions share module mocks between test files in the same process.
  const tests = new Glob('src/runtime-host/**/*.{test,spec}.{ts,tsx,js,jsx,mjs,cjs,mts,cts}');
  const files = [...tests.scanSync()].sort();
  if (!files.length) throw new Error('No runtime tests found');
  for (const file of files) test('./' + file);
}
