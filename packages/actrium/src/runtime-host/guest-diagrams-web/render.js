import { parse } from '@goaskaway/supramark-core';
import { createWebDiagramEngine } from '@goaskaway/supramark-engines/web';
import { normalizeSvg } from 'supramark-svg-normalizer';
import { canRenderGuestDiagram } from '../guest-diagram-policy.mjs';

const engine = createWebDiagramEngine();

function sizeOf(svg, pixelsPerUnit, maxHeight) {
  const viewBox = svg.getAttribute('viewBox')?.trim().split(/[\s,]+/u).map(Number);
  const width = viewBox?.[2] ?? Number.parseFloat(svg.getAttribute('width'));
  const height = viewBox?.[3] ?? Number.parseFloat(svg.getAttribute('height'));
  if (!(Number.isFinite(width) && Number.isFinite(height) && width > 0 && height > 0)) {
    throw new Error('The SVG has no usable dimensions.');
  }
  const scale = Math.min(pixelsPerUnit, 1000 / width, maxHeight / height);
  return { width: Math.max(1, Math.round(width * scale)), height: Math.max(1, Math.round(height * scale)) };
}

async function diagramImage(markup, displayMath, dark) {
  // Chromium will not export a canvas with SVG foreignObject labels. Convert those labels to SVG text.
  const normalized = /<foreignObject\b/iu.test(markup) ? normalizeSvg(markup) : markup;
  const document = new DOMParser().parseFromString(normalized, 'image/svg+xml');
  const svg = document.documentElement;
  if (svg.localName !== 'svg') throw new Error('The renderer did not produce valid SVG.');
  svg.querySelectorAll('image, feImage').forEach((image) => image.remove());
  const math = typeof displayMath === 'boolean';
  if (math) svg.setAttribute('color', dark ? '#f5f5f5' : '#191a1d');
  // MathJax uses 1000 SVG units per em.
  const { width, height } = sizeOf(svg, math ? 0.024 : 1, math ? 240 : 500);
  svg.setAttribute('width', String(width));
  svg.setAttribute('height', String(height));
  const url = URL.createObjectURL(new Blob([new XMLSerializer().serializeToString(svg)], { type: 'image/svg+xml' }));
  try {
    const image = new Image();
    image.src = url;
    await image.decode();
    const canvas = window.document.createElement('canvas');
    canvas.width = width * 2;
    canvas.height = height * 2;
    canvas.getContext('2d').drawImage(image, 0, 0, canvas.width, canvas.height);
    return { uri: canvas.toDataURL('image/png'), width, height };
  } finally {
    URL.revokeObjectURL(url);
  }
}

async function diagramRequest(markdown) {
  const { children } = await parse(markdown);
  const diagram = children.length === 1 && children[0];
  if (diagram?.type !== 'diagram' || !canRenderGuestDiagram(diagram)) {
    throw new Error('Unsupported diagram source.');
  }
  return { engine: diagram.engine, code: diagram.code, options: diagram.meta };
}

async function renderSource(markdown, displayMath, dark) {
  if (typeof markdown !== 'string' || markdown.length > 64 * 1024) {
    throw new Error('Invalid rendering source.');
  }
  const request = typeof displayMath === 'boolean'
    ? { engine: 'math', code: markdown, options: { displayMode: displayMath } }
    : await diagramRequest(markdown);
  const result = await engine.render(request);
  if (!result.success) throw new Error(result.error?.message ?? result.payload);
  return diagramImage(result.payload, displayMath, dark);
}

const bridge = globalThis.chrome?.webview;
bridge?.addEventListener('message', async ({ data: { id, markdown, displayMath, dark } }) => {
  try {
    bridge.postMessage({ id, image: await renderSource(markdown, displayMath, dark) });
  } catch (error) {
    bridge.postMessage({ id, error: error instanceof Error ? error.message : String(error) });
  }
});
