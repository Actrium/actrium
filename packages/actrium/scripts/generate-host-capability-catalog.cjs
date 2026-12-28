const fs = require('node:fs');
const ts = require('typescript');

// Compile the same TypeScript inputs Metro bundles. This runs in its own
// process and uses the existing workspace toolchain.
require.extensions['.ts'] = (module, filename) => {
  const source = fs.readFileSync(filename, 'utf8');
  const { outputText } = ts.transpileModule(source, {
    fileName: filename,
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  });
  module._compile(outputText, filename);
};

const { FRONT_CAPABILITY_DEFINITIONS, COMPONENT_WHITELIST } = require('../src/runtime-host/capability-model.ts');
const { capabilityAliases } = require('../src/runtime-host/capabilities.ts');

const utf8 = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));
const [platform, output] = process.argv.slice(2);
if (platform !== undefined && !['--windows', '--macos'].includes(platform)) throw new Error('Unknown platform');
// Keep the existing mobile and Windows catalogs unchanged.
const available = name => platform === '--macos' || (name !== 'host:fs' && !name.startsWith('host:fs.'));
// RNW has no Speech or TTS modules and cannot offer these capabilities.
const isImplemented = name => FRONT_CAPABILITY_DEFINITIONS[name].implemented
  && (platform !== '--windows' || !/^host:(speech|tts)\./.test(name));
const capabilities = Object.fromEntries(Object.keys(FRONT_CAPABILITY_DEFINITIONS).filter(available).sort(utf8)
  .map(name => [name, isImplemented(name)]));
const aliases = Object.fromEntries(Object.entries(capabilityAliases()).filter(([name]) => available(name)).sort(([a], [b]) => utf8(a, b))
  .map(([name, targets]) => [name, targets.sort(utf8)]));
const components = Array.from(new Set(COMPONENT_WHITELIST)).sort(utf8);
const catalog = JSON.stringify({ capabilities, aliases, components }, null, 2) + '\n';
if (output) fs.writeFileSync(output, catalog);
else process.stdout.write(catalog);
