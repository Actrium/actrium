import React, { useEffect, useState } from 'react';
import { NativeModules, Pressable, Text, View } from 'react-native';
import { useCopyCode } from './DocumentSelectionSurface';
import zh from './locales/zh-Hans/plantuml.json';

const en = {
  title: 'Unable to display this diagram',
  resource: 'For your privacy, access to external resources or environment variables was blocked.',
  unsupported: 'Some syntax in this diagram is not supported yet.',
  failed: 'Rendering failed. Check the diagram source and any resources it references.',
  show: 'View source', hide: 'Hide source', copy: 'Copy source',
  copied: 'Copied', copyFailed: 'Copy failed. Try again',
};

// This classification only selects copy. The adapter enforces the policy.
export function plantumlFailure(error, code) {
  if (!error.startsWith('Unsupported Guest PlantUML diagram.')) return 'failed';
  const reference = /^\s*!(?:include(?:url|_once|_many)?|import)\b|%(?:getenv|load_json|load_yaml|file_exists)\s*\(|<img\s*:/im;
  return reference.test(code) ? 'resource' : 'unsupported';
}

export function PlantumlError({ code, error, dark }) {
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
  const language = NativeModules.SettingsManager?.settings?.AppleLanguages?.[0]
    ?? globalThis.Intl?.DateTimeFormat?.().resolvedOptions().locale;
  const labels = /^zh\b/i.test(language) ? zh : en;
  const reason = plantumlFailure(error, code);
  useEffect(() => {
    console.warn('[Supramark] PlantUML render failed:', reason);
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
    {expanded && <Text selectable style={{ color, fontFamily: 'Menlo', fontSize: 13 }}>{code}</Text>}
  </View>;
}
