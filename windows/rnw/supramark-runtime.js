import { TurboModuleRegistry } from 'react-native';
import { registerNativeParserAdapter } from '@goaskaway/supramark-core/rn';
import { registerNativeEngineAdapter } from '@goaskaway/supramark-engines/rn';
import { guestDiagramEngines } from '../../packages/actrium/src/runtime-host/guest-diagram-policy.mjs';
import { createSupramarkRequests } from './supramark-requests.mjs';

// The adapter registry and this connection both belong to the Helper process.
const requests = createSupramarkRequests((message) => {
  const renderer = TurboModuleRegistry.get('ActriumRenderer');
  if (!renderer) throw new Error('The Windows SupraMark runtime is unavailable.');
  return renderer.request(message);
});

registerNativeParserAdapter({ parseJson: requests.parse, parseJsonWithOptions: requests.parse });

for (const engine of guestDiagramEngines) {
  registerNativeEngineAdapter({ engine, render: (source, options) => requests.render(engine, source, options) });
}
