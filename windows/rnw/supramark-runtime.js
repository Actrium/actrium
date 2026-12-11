import '@goaskaway/supramark-markdown-native-rn';
import '@goaskaway/supramark-d2-native-rn';
import '@goaskaway/supramark-mermaid-native-rn';
import '@goaskaway/supramark-plantuml-native-rn';
import { getNativeEngineAdapter, registerNativeEngineAdapter } from '@goaskaway/supramark-engines/rn';
import structuredClone from '@ungap/structured-clone';
import { canRenderGuestDiagram } from '../../packages/actrium/src/runtime-host/guest-diagram-policy.mjs';

// Vega-Lite requires structuredClone when its module is first loaded.
globalThis.structuredClone ??= structuredClone;

const plantuml = getNativeEngineAdapter('plantuml');
registerNativeEngineAdapter({
  ...plantuml,
  engine: 'plantuml',
  render(source, options) {
    if (!canRenderGuestDiagram({ engine: 'plantuml', code: source })) {
      throw new Error('Unsupported Guest PlantUML diagram.');
    }
    return plantuml.render(source, options);
  },
});
