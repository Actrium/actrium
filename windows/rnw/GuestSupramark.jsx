import React from 'react';
import { Text } from 'react-native';
import { Supramark as SupramarkRenderer } from '@goaskaway/supramark-rn';
import { InitialScrollContent } from 'keel/host/preset';
import { renderWeatherCard } from '../../packages/actrium/src/runtime-host/guest-weather-card';
import { useGuestSelection } from './GuestSelection';
import { createMarkdownUpdates } from './supramark-requests.mjs';

const config = { features: [{ id: '@supramark/feature-math', enabled: true }] };
const containerRenderers = { weather: renderWeatherCard };
// RNW uses an 80% baseline for fixed lines. Leave room for the inline MathJax view.
const textLineHeight = 26;

function useMarkdownSnapshot(markdown, sourceState) {
  const [snapshot, setSnapshot] = React.useState({ markdown, sourceState });
  const updates = React.useMemo(() => createMarkdownUpdates((next, state) => {
    setSnapshot((current) => current.markdown === next && current.sourceState === state
      ? current : { markdown: next, sourceState: state });
  }), []);
  React.useLayoutEffect(() => updates.cancel, [updates]);
  React.useLayoutEffect(() => { updates.update(markdown, sourceState); }, [updates, markdown, sourceState]);
  return sourceState === 'complete' ? { markdown, sourceState } : snapshot;
}

function StreamingSupramark({ markdown, sourceState, ...props }) {
  const snapshot = useMarkdownSnapshot(markdown, sourceState);
  return <SupramarkRenderer {...props} {...snapshot} />;
}

export function Supramark({ markdown, sourceState = 'streaming', theme, paddingHorizontal, variant }) {
  const selection = useGuestSelection();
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
      <StreamingSupramark markdown={markdown} sourceState={sourceState} theme={dark ? 'dark' : 'light'}
        config={config} styles={styles} selection={selection} containerRenderers={containerRenderers} />
    )}
  </InitialScrollContent>;
}
