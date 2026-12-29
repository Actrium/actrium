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

const { FRONT_CAPABILITIES, FRONT_CAPABILITY_DEFINITIONS, supportedCapabilities, COMPONENT_WHITELIST } = require('../src/runtime-host/capability-model.ts');
const { capabilityAliases } = require('../src/runtime-host/capabilities.ts');

const utf8 = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));
const [flag = '--android', output] = process.argv.slice(2);
if (!['--macos', '--windows', '--android', '--ios'].includes(flag)) {
  throw new Error(`Unsupported Keel Host platform: ${flag}`);
}
const supported = supportedCapabilities(flag.slice(2));
// Only advertise extra grants on the platforms that enforce them.
const available = name => !FRONT_CAPABILITY_DEFINITIONS[name].grantOnly || supported.has(name);
const capabilities = Object.fromEntries(FRONT_CAPABILITIES.filter(available).sort(utf8)
  .map(name => [name, supported.has(name)]));
const aliases = Object.fromEntries(Object.entries(capabilityAliases()).sort(([a], [b]) => utf8(a, b))
  .map(([name, targets]) => [name, targets.filter(available).sort(utf8)])
  .filter(([, targets]) => targets.length));
const components = Array.from(new Set(COMPONENT_WHITELIST)).sort(utf8);
const catalog = JSON.stringify({ capabilities, aliases, components }, null, 2) + '\n';
if (output) fs.writeFileSync(output, catalog);
else process.stdout.write(catalog);
