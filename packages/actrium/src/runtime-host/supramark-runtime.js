import '@goaskaway/supramark-markdown-native-rn';
import '@goaskaway/supramark-d2-native-rn';
import '@goaskaway/supramark-mermaid-native-rn';
import * as plantuml from '@goaskaway/supramark-plantuml-native-rn';
import { registerNativeEngineAdapter } from '@goaskaway/supramark-engines/rn';
import structuredClone from '@ungap/structured-clone';
import { createGuestPlantumlAdapter } from './guest-diagram-policy.mjs';

// Vega-Lite requires structuredClone when its module is first loaded.
globalThis.structuredClone ??= structuredClone;

// Load the package's default adapter before overriding it, even with inline requires.
registerNativeEngineAdapter(createGuestPlantumlAdapter(plantuml.renderRestricted));
