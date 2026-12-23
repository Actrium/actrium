// Yarn installs its own renderer outside the workspace's pnpm patch pipeline.
const { execFileSync, spawnSync } = require('node:child_process');
const path = require('node:path');
const { realpathSync } = require('node:fs');
const { patchedDependencies } = require('../../package.json').pnpm;
const name = '@goaskaway/supramark-rn';
const version = require('../package.json').dependencies[name];
const patch = patchedDependencies[`${name}@${version}`];
if (!patch) throw new Error(`Missing shared scheduling patch for ${name}@${version}`);

const cwd = path.resolve(__dirname, '../..');
const target = realpathSync(path.join(cwd, 'android/node_modules', name));
const directory = path.relative(cwd, target).split(path.sep).join('/');
const args = ['apply', `--directory=${directory}`, patch];
if (spawnSync('git', [...args, '--reverse', '--check'], { cwd }).status !== 0) {
  execFileSync('git', args, { cwd, stdio: 'inherit' });
}
