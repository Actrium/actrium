import { registerNativeParserAdapter } from '@goaskaway/supramark-core/rn';
import { registerNativeEngineAdapter } from '@goaskaway/supramark-engines/rn';
import { guestDiagramEngines } from '../../packages/actrium/src/runtime-host/guest-diagram-policy.mjs';

// The adapter registry belongs to the RNW process, which can have several views.
// Each connection reaches the same offline runtime without using Guest capabilities.
const connections = new Set();

export function connectSupramarkRuntime(request) {
  connections.add(request);
  return () => { connections.delete(request); };
}

async function processRequest(request) {
  let disconnected;
  for (const connection of [...connections]) {
    if (!connections.has(connection)) continue;
    try {
      return await connection('supramark.process', request);
    } catch (error) {
      if (connections.has(connection)) throw error;
      disconnected = error;
    }
  }
  throw new Error('The Windows SupraMark runtime is unavailable.', { cause: disconnected });
}

registerNativeParserAdapter({
  parseJson: (source) => processRequest({ operation: 'parse', source }),
  parseJsonWithOptions: (source, options) => processRequest({ operation: 'parse', source, options }),
});

for (const engine of guestDiagramEngines) {
  registerNativeEngineAdapter({ engine, render: (source, options) => processRequest({ operation: 'render', engine, source, options }) });
}
