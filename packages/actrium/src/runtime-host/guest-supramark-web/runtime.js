import { parseJson } from '@goaskaway/supramark-markdown-web';
import { createWebDiagramEngine } from '@goaskaway/supramark-engines/web';
import { canRenderGuestDiagram } from '../guest-diagram-policy.mjs';
import { processSupramarkRequest } from './requests.mjs';

const diagramEngine = createWebDiagramEngine();
const runtime = {
  parseJson,
  render(request) {
    if (!canRenderGuestDiagram(request)) throw new Error('Unsupported Guest diagram.');
    return diagramEngine.render(request);
  },
};

const bridge = globalThis.chrome?.webview;
bridge?.addEventListener('message', async ({ data: { id, request } }) => {
  try {
    bridge.postMessage({ id, result: await processSupramarkRequest(request, runtime) });
  } catch (error) {
    bridge.postMessage({ id, error: error instanceof Error ? error.message : String(error) });
  }
});
bridge?.postMessage('ready');
