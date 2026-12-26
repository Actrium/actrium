import './supramark-runtime';
import React, { useCallback, useContext, useLayoutEffect, useMemo } from 'react';
import { I18nManager, Platform, ScrollView, Text, View } from 'react-native';
import { DiagramError } from './guest-diagram-error';
import { Supramark as SupramarkRenderer } from '@goaskaway/supramark-rn';
import { createIndependentMessageScheduler } from './markdown-parse-scheduler.mjs';
import { InitialScrollContent } from 'keel/host/preset';
import { DocumentSelectionContext, useCopyCode } from './DocumentSelectionSurface';
import { SelectionScrollContext } from './selection-scroll';
import { renderHtmlCard, useHtmlPageHandler } from './guest-html-page';
import { renderWeatherCard } from './guest-weather-card';

// Keep adjacent history windows warm while retaining the renderer's byte limit.
const baseConfig = {
  options: { cache: true },
  diagram: { defaultCache: { maxSize: 256 } },
  features: [{ id: '@supramark/feature-math', enabled: true }],
};

function diagramAlignment(align) {
  if (align === 'left' || align === 'right') {
    return (align === 'left') !== I18nManager.isRTL ? 'flex-start' : 'flex-end';
  }
  return align;
}

const containerRenderers = { weather: renderWeatherCard, html: renderHtmlCard };

function useMarkdownSelection() {
  const surface = useContext(DocumentSelectionContext);
  const reportGesture = useContext(SelectionScrollContext);
  // Appended revisions share a mounted renderer and its selection handle.
  const selection = useMemo(() => {
    let handle = null;
    const source = Symbol();
    const mobile = Platform.OS === 'ios' || Platform.OS === 'android';
    return {
      enabled: true,
      toolbar: surface?.toolbar === true,
      onGestureActiveChange: mobile && reportGesture ? active => reportGesture(source, active) : undefined,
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
  }, [surface, reportGesture]);
  useLayoutEffect(() => () => selection.onHandleReady(null), [selection]);
  return selection;
}

function MarkdownDocument({
  createMessageScheduler, markdown, sourceState, theme, paddingHorizontal, diagramHeight, diagramAlign,
  onOpenHtmlPage, onPreviewError,
}) {
  const selection = useMarkdownSelection();
  const onCopyCode = useCopyCode();
  const openPage = useHtmlPageHandler(onOpenHtmlPage);
  const scheduleDocumentParse = useMemo(createMessageScheduler, [createMessageScheduler]);
  const config = useMemo(() => {
    if (diagramHeight === undefined && diagramAlign === undefined) return baseConfig;
    return {
      ...baseConfig,
      diagram: { ...baseConfig.diagram, height: diagramHeight, align: diagramAlign },
    };
  }, [diagramHeight, diagramAlign]);
  const diagramErrorFallback = useCallback(({ engine, source, error }) => {
    const message = error.details ? error.message + ': ' + error.details : error.message;
    const content = <DiagramError key={engine + ':' + source} code={source} error={message} dark={theme === 'dark'} />;
    if (diagramHeight === undefined && diagramAlign === undefined) return content;
    const style = { width: '100%', height: diagramHeight, alignSelf: diagramAlignment(diagramAlign) };
    return <View style={style} testID="supramark-diagram-error">
      {diagramHeight === undefined ? content : <ScrollView>{content}</ScrollView>}
    </View>;
  }, [diagramHeight, diagramAlign, theme]);
  const styles = useMemo(() => (
    paddingHorizontal === undefined ? undefined : { root: { paddingHorizontal } }
  ), [paddingHorizontal]);
  return <SupramarkRenderer markdown={markdown} sourceState={sourceState}
    scheduleDocumentParse={scheduleDocumentParse} config={config} theme={theme}
    diagramErrorFallback={diagramErrorFallback}
    selection={selection} styles={styles} onCopyCode={onCopyCode}
    onOpenHtmlPage={openPage} onError={onPreviewError} containerRenderers={containerRenderers} />;
}

export function GuestMarkdown({
  createMessageScheduler = createIndependentMessageScheduler,
  markdown, sourceState = 'streaming', theme, paddingHorizontal, diagramHeight, diagramAlign, variant,
  onOpenHtmlPage, onPreviewError,
}) {
  if (typeof markdown !== 'string' || (variant !== 'error' && markdown.length > 64 * 1024)) {
    return <Text>Invalid Markdown source.</Text>;
  }
  if (sourceState !== 'streaming' && sourceState !== 'complete') {
    return <Text>Invalid Markdown source state.</Text>;
  }
  if (paddingHorizontal !== undefined && (!Number.isFinite(paddingHorizontal) || paddingHorizontal < 0)) {
    return <Text>Invalid Markdown padding.</Text>;
  }
  if (diagramHeight !== undefined && (!Number.isFinite(diagramHeight) || diagramHeight <= 0)) {
    return <Text>Invalid diagram height.</Text>;
  }
  if (diagramAlign !== undefined && !['left', 'center', 'right'].includes(diagramAlign)) {
    return <Text>Invalid diagram alignment.</Text>;
  }
  if (variant !== undefined && variant !== 'error') {
    return <Text>Invalid Markdown variant.</Text>;
  }
  const dark = theme === 'dark';
  return <InitialScrollContent>
    {variant === 'error' ? (
      <Text selectable style={{ paddingHorizontal, color: dark ? '#f5f5f5' : '#191a1d' }}>{markdown}</Text>
    ) : (
      <MarkdownDocument createMessageScheduler={createMessageScheduler} markdown={markdown} sourceState={sourceState}
        theme={dark ? 'dark' : 'light'} paddingHorizontal={paddingHorizontal}
        diagramHeight={diagramHeight} diagramAlign={diagramAlign}
        onOpenHtmlPage={onOpenHtmlPage} onPreviewError={onPreviewError} />
    )}
  </InitialScrollContent>;
}

export const Supramark = React.memo(function Supramark(props) {
  return <GuestMarkdown {...props} createMessageScheduler={createIndependentMessageScheduler} />;
});
