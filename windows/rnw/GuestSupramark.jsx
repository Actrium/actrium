import '../../packages/actrium/src/runtime-host/supramark-runtime';
import React from 'react';
import { Text } from 'react-native';
import { Supramark as SupramarkRenderer } from '@goaskaway/supramark-rn';
import { InitialScrollContent } from 'keel/host/preset';
import { useCopyCode } from '../../packages/actrium/src/runtime-host/DocumentSelectionSurface';
import { renderHtmlCard, useHtmlPageHandler } from '../../packages/actrium/src/runtime-host/guest-html-page';
import { renderWeatherCard } from '../../packages/actrium/src/runtime-host/guest-weather-card';
import { useGuestSelection } from './GuestSelection';
import { createMarkdownParseScheduler } from '../../packages/actrium/src/runtime-host/markdown-parse-scheduler.mjs';

const config = { features: [{ id: '@supramark/feature-math', enabled: true }] };
const containerRenderers = { weather: renderWeatherCard, html: renderHtmlCard };
// RNW uses an 80% baseline for fixed lines. Leave room for the inline MathJax view.
const textLineHeight = 26;
const createMessageScheduler = createMarkdownParseScheduler();

export function Supramark({ markdown, sourceState = 'streaming', theme, paddingHorizontal, variant, onOpenHtmlPage, onPreviewError }) {
  const selection = useGuestSelection();
  const onCopyCode = useCopyCode();
  const openPage = useHtmlPageHandler(onOpenHtmlPage);
  const scheduleDocumentParse = React.useMemo(createMessageScheduler, []);
  const styles = React.useMemo(() => ({
    root: { paddingHorizontal },
    paragraph: { lineHeight: textLineHeight },
    listItemText: { lineHeight: textLineHeight },
    tableCellText: { lineHeight: textLineHeight },
  }), [paddingHorizontal]);
  if (typeof markdown !== 'string' || (variant !== 'error' && markdown.length > 64 * 1024)) {
    return <Text>Invalid Markdown source.</Text>;
  }
  if (sourceState !== 'streaming' && sourceState !== 'complete') return <Text>Invalid Markdown source state.</Text>;
  if (paddingHorizontal !== undefined && (!Number.isFinite(paddingHorizontal) || paddingHorizontal < 0)) {
    return <Text>Invalid Markdown padding.</Text>;
  }
  if (variant !== undefined && variant !== 'error') return <Text>Invalid Markdown variant.</Text>;

  const dark = theme === 'dark';
  return <InitialScrollContent>
    {variant === 'error' ? (
      <Text selectable style={{ paddingHorizontal, color: dark ? '#f5f5f5' : '#191a1d' }}>{markdown}</Text>
    ) : (
      <SupramarkRenderer markdown={markdown} sourceState={sourceState}
        scheduleDocumentParse={scheduleDocumentParse} theme={dark ? 'dark' : 'light'}
        config={config} styles={styles} selection={selection} onCopyCode={onCopyCode} containerRenderers={containerRenderers}
        onOpenHtmlPage={openPage} onError={onPreviewError} />
    )}
  </InitialScrollContent>;
}
