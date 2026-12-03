import React from 'react';
import { Text, View } from 'react-native';
import { parse as parseYaml } from 'yaml';

function parseWeatherData(node) {
  // The native Markdown parser keeps supplied weather readings in the raw body.
  if (typeof node.value !== 'string') return null;
  const format = node.data?.format ?? 'yaml';
  try {
    if (format === 'json') return JSON.parse(node.value);
    if (format === 'yaml') return parseYaml(node.value, { maxAliasCount: 0, logLevel: 'silent' });
  } catch {
    return null;
  }
  return null;
}

export function renderWeatherCard({ node, key, styles }) {
  const data = parseWeatherData(node);
  if (!data || typeof data !== 'object' || Array.isArray(data)) {
    return <Text key={key} style={styles.paragraph}>Weather data unavailable.</Text>;
  }

  const { location, temperature, units = 'metric', source } = data;
  if (typeof location !== 'string' || !location.trim() || !Number.isFinite(temperature) ||
      (units !== 'metric' && units !== 'imperial')) {
    return <Text key={key} style={styles.paragraph}>Weather data unavailable.</Text>;
  }

  const unit = units === 'metric' ? '°C' : '°F';
  const sourceLabel = typeof source === 'string' ? source.trim() : '';
  const textStyle = [styles.paragraph, { color: '#222329' }];
  return (
    <View key={key} style={{ backgroundColor: '#ffffff', borderRadius: 8, padding: 12, gap: 4 }}>
      <Text style={textStyle}>{location.trim()}</Text>
      <Text style={[textStyle, { fontSize: 24, fontWeight: '600', lineHeight: 30 }]}>{`${temperature} ${unit}`}</Text>
      {sourceLabel ? <Text style={textStyle}>{sourceLabel}</Text> : null}
    </View>
  );
}
