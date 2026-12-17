import React, { useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Text } from 'react-native';
import '@goaskaway/supramark-d2-native-rn';
import '@goaskaway/supramark-markdown-native-rn';
import '@goaskaway/supramark-mermaid-native-rn';
import '@goaskaway/supramark-plantuml-native-rn';
import { parse } from '@goaskaway/supramark-core/rn';
import { Supramark as SupramarkRenderer } from '@goaskaway/supramark-rn';
import structuredClone from '@ungap/structured-clone';
import { InitialScrollContent } from 'keel/host/preset';
import { DocumentSelectionContext, useCopyCode } from './DocumentSelectionSurface';
import { canRenderGuestDiagram } from './guest-diagram-policy.mjs';
import { renderHtmlCard, useHtmlPageHandler } from './guest-html-page';
import { renderWeatherCard } from './guest-weather-card';

// Vega-Lite requires structuredClone when its module is first loaded.
globalThis.structuredClone ??= structuredClone;

const config = { features: [{ id: '@supramark/feature-math', enabled: true }] };
const containerRenderers = { weather: renderWeatherCard, html: renderHtmlCard };

function displayNodes(node, allowHtml) {
  const children = node.children?.flatMap((child) => displayNodes(child, allowHtml));
  switch (node.type) {
    case 'link':
      return children ?? [];
    case 'container':
      return node.name === 'weather' || (allowHtml && node.name === 'html') ? [node] : children ?? [];
    case 'image':
      return [{ type: 'text', value: node.alt ?? '' }];
    case 'diagram':
      return canRenderGuestDiagram(node) ? [node] : [{ type: 'code', value: node.code }];
    default:
      return [children ? { ...node, children } : node];
  }
}

function errorDocument(text) {
  return {
    type: 'root', ast_version: 2, diagnostics: [],
    children: [{ type: 'paragraph', children: [{ type: 'text', value: text }] }],
  };
}

function useMarkdownSelection(rendererKey) {
  const surface = useContext(DocumentSelectionContext);
  // Appended revisions share a mounted renderer and its selection handle.
  const selection = useMemo(() => {
    let handle = null;
    return {
      enabled: true,
      toolbar: surface?.toolbar === true,
      onAction(request) {
        const text = typeof request.payload === 'string' ? request.payload : request.text;
        if (text) surface?.writeText(text);
      },
      onHandleReady(next) {
        if (handle) surface?.update(handle, false);
        handle = next;
      },
      onSelectionChange(range) {
        if (handle) surface?.update(handle, range != null && (
          range.anchor.unitId !== range.focus.unitId || range.anchor.offset !== range.focus.offset
        ));
      },
    };
  }, [surface, rendererKey]);
  useLayoutEffect(() => () => selection.onHandleReady(null), [selection]);
  return selection;
}

async function parseMarkdownRevisions(worker, setResult) {
  worker.running = true;
  for (let markdown = worker.latest; markdown !== null; markdown = worker.latest) {
    try {
      const ast = await parse(markdown, { config });
      if (worker.latest?.startsWith(markdown)) {
        setResult({ document: { markdown, ast }, failedMarkdown: null });
      }
    } catch {
      if (worker.latest === markdown) {
        setResult((previous) => ({ ...previous, failedMarkdown: markdown }));
      }
    }
    if (worker.latest === markdown) break;
  }
  worker.running = false;
}

function useParsedMarkdown(markdown, error) {
  const [result, setResult] = useState({ document: null, failedMarkdown: null });
  const ref = useRef(null);
  useEffect(() => () => {
    if (ref.current) ref.current.latest = null;
    ref.current = null;
  }, []);
  useEffect(() => {
    if (error) return;
    let worker = ref.current;
    if (!worker || (worker.running && !markdown.startsWith(worker.latest))) {
      // A replacement has no usable prefix in the old job. Start it immediately.
      if (worker) worker.latest = null;
      worker = { latest: null, running: false };
      ref.current = worker;
    }
    worker.latest = markdown;
    // An in-flight prefix can still be shown as new text arrives. Skip queued
    // intermediate inputs and parse the latest revision when it finishes.
    if (!worker.running) void parseMarkdownRevisions(worker, setResult);
  }, [error, markdown]);
  return result;
}

function MarkdownDocument({ markdown, sourceState, theme, paddingHorizontal, variant, onOpenHtmlPage, onPreviewError }) {
  const error = variant === 'error';
  const result = useParsedMarkdown(markdown, error);
  const literalKey = error ? markdown : undefined;
  const styles = useMemo(() => (
    paddingHorizontal === undefined ? undefined : { root: { paddingHorizontal } }
  ), [paddingHorizontal]);
  const literal = useMemo(() => error ? errorDocument(markdown) : null, [error, markdown]);
  const parsed = result.document;
  const openPage = useHtmlPageHandler(onOpenHtmlPage);
  const allowHtml = !!openPage;
  const ast = useMemo(() => parsed && displayNodes(parsed.ast, allowHtml)[0], [parsed, allowHtml]);
  const matchingDocument = parsed && markdown.startsWith(parsed.markdown) ? { markdown: parsed.markdown, ast } : null;
  const document = literal ? { markdown, ast: literal } : matchingDocument;
  const failed = !literal && result.failedMarkdown === markdown;
  const selection = useMarkdownSelection(!failed && document ? literalKey : null);
  const onCopyCode = useCopyCode();

  useEffect(() => {
    if (failed && typeof onPreviewError === 'function') onPreviewError();
  }, [failed, onPreviewError]);
  if (failed) {
    return <InitialScrollContent><Text style={styles?.root}>Could not parse Markdown.</Text></InitialScrollContent>;
  }
  // The renderer registers its selection handle on mount, so each literal revision needs a new mount.
  return <InitialScrollContent>
    {document ? <SupramarkRenderer key={literalKey} markdown={document.markdown} ast={document.ast}
      sourceState={document.markdown === markdown ? sourceState : 'streaming'}
      config={config} theme={theme} selection={selection} styles={styles} onCopyCode={onCopyCode}
      onOpenHtmlPage={openPage} onError={onPreviewError} containerRenderers={containerRenderers} /> : null}
  </InitialScrollContent>;
}

export function Supramark({ markdown, sourceState = 'streaming', theme, paddingHorizontal, variant, onOpenHtmlPage, onPreviewError }) {
  if (typeof markdown !== 'string' || (variant !== 'error' && markdown.length > 64 * 1024)) {
    return <Text>Invalid Markdown source.</Text>;
  }
  if (sourceState !== 'streaming' && sourceState !== 'complete') {
    return <Text>Invalid Markdown source state.</Text>;
  }
  if (paddingHorizontal !== undefined && (!Number.isFinite(paddingHorizontal) || paddingHorizontal < 0)) {
    return <Text>Invalid Markdown padding.</Text>;
  }
  if (variant !== undefined && variant !== 'error') {
    return <Text>Invalid Markdown variant.</Text>;
  }
  return <MarkdownDocument key={variant} markdown={markdown} sourceState={sourceState}
    theme={theme === 'dark' ? 'dark' : 'light'} paddingHorizontal={paddingHorizontal} variant={variant}
    onOpenHtmlPage={onOpenHtmlPage} onPreviewError={onPreviewError} />;
}
