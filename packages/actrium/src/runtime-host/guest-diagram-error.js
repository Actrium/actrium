import React, { useEffect, useState } from 'react';
import { I18nManager, NativeModules, Pressable, ScrollView, Text, View } from 'react-native';
import { useCopyCode } from './DocumentSelectionSurface';
import zhHant from './locales/zh-Hant/diagram.json';
import zhHans from './locales/zh-Hans/diagram.json';

const en = {
  title: 'Unable to display this diagram',
  resource: 'For your privacy, access to external resources or environment variables was blocked.',
  failed: 'Rendering failed. Check the diagram source and any resources it references.',
  show: 'View source', hide: 'Hide source', copy: 'Copy source',
  copied: 'Copied', copyFailed: 'Copy failed. Try again',
};

// This classification only selects copy. The adapter enforces the policy.
export function diagramFailure({ code, message }) {
  // The RN engine wraps native rejections as render_error, retaining only the message.
  if (code === 'RESOURCE_DENIED' || message === 'PlantUML resource access denied'
    || message.endsWith('Guest Graphviz diagrams cannot load external files.')
    || message.endsWith('Guest charts cannot load external resources.')) return 'resource';
  return 'failed';
}

export function DiagramError({ layout: { height, align }, ...props }) {
  const Container = height === undefined ? View : ScrollView;
  let alignSelf = align;
  if (align === 'left' || align === 'right') {
    alignSelf = (align === 'left') !== I18nManager.isRTL ? 'flex-start' : 'flex-end';
  }
  return (
    <View testID="supramark-diagram-error" style={{ width: '100%', height, alignSelf, overflow: 'hidden' }}>
      <Container style={{ width: '100%' }}>
        <DiagramErrorCard {...props} />
      </Container>
    </View>
  );
}

function diagramLabels() {
  const manager = NativeModules.SettingsManager;
  const settings = manager?.settings ?? manager?.getConstants?.()?.settings;
  const language = settings?.AppleLanguages?.[0] ?? I18nManager.getConstants().localeIdentifier;
  if (!/^zh(?:[-_]|$)/i.test(language)) return en;
  return /^zh[-_](?:Hant|TW|HK|MO)(?:[-_]|$)/i.test(language) ? zhHant : zhHans;
}

function DiagramErrorCard({ code, error, dark }) {
  const [expanded, setExpanded] = useState(false);
  const copy = useCopyCode();
  const [copyLabel, setCopyLabel] = useState('copy');
  async function copySource() {
    try {
      await copy(code);
      setCopyLabel('copied');
    } catch {
      setCopyLabel('copyFailed');
    }
  }
  const labels = diagramLabels();
  const reason = diagramFailure(error);
  useEffect(() => {
    console.warn('[Supramark] Diagram render failed:', reason);
  }, [reason]);
  const color = dark ? '#eeeeef' : '#25262b';
  const action = { color: dark ? '#93c5fd' : '#1856a4', fontWeight: '500' };
  return <View style={{ backgroundColor: dark ? '#292a2e' : '#f3f4f6', borderRadius: 10, padding: 14, gap: 8 }}>
    <Text style={{ color, fontWeight: '600' }}>{labels.title}</Text>
    <Text style={{ color: dark ? '#c5c7cd' : '#50545d' }}>{labels[reason]}</Text>
    <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 14 }}>
      <Pressable accessibilityRole="button" accessibilityState={{ expanded }} onPress={() => setExpanded(!expanded)}>
        <Text style={action}>{expanded ? labels.hide : labels.show}</Text>
      </Pressable>
      {copy && <Pressable accessibilityRole="button" onPress={copySource}>
        <Text style={action}>{labels[copyLabel]}</Text>
      </Pressable>}
    </View>
    {expanded && <Text selectable style={{ color, fontSize: 13 }}>{code}</Text>}
  </View>;
}
