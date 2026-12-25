// Yarn installs its own renderer outside the workspace's pnpm patch pipeline.
const { execFileSync, spawnSync } = require('node:child_process');
const path = require('node:path');
const { readFileSync, realpathSync } = require('node:fs');
const { patchedDependencies } = require('../../package.json').pnpm;
const name = '@goaskaway/supramark-rn';
const version = require('../package.json').dependencies[name];
const patch = patchedDependencies[`${name}@${version}`];
if (!patch) throw new Error(`Missing shared renderer patch for ${name}@${version}`);

const cwd = path.resolve(__dirname, '../..');
const target = realpathSync(path.join(cwd, 'android/node_modules', name));
const directory = path.relative(cwd, target).split(path.sep).join('/');
// An existing Yarn install may already have the scheduling changes alone.
const args = ['apply', `--directory=${directory}`];
const files = readFileSync(path.join(cwd, patch), 'utf8').split(/^(?=diff --git )/m);
for (const input of files) {
  if (spawnSync('git', [...args, '--reverse', '--check'], { cwd, input }).status !== 0) {
    execFileSync('git', args, { cwd, input, stdio: ['pipe', 'inherit', 'inherit'] });
  }
}
