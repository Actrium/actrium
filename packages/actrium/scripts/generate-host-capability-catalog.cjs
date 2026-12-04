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
const capabilities = Object.fromEntries(Object.keys(FRONT_CAPABILITY_DEFINITIONS).sort(utf8)
  .map(name => [name, FRONT_CAPABILITY_DEFINITIONS[name].implemented]));
const aliases = Object.fromEntries(Object.entries(capabilityAliases()).sort(([a], [b]) => utf8(a, b))
  .map(([name, targets]) => [name, targets.sort(utf8)]));
const components = Array.from(new Set(COMPONENT_WHITELIST)).sort(utf8);
process.stdout.write(JSON.stringify({ capabilities, aliases, components }, null, 2) + '\n');
