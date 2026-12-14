import React, { useMemo } from 'react';
import { Pressable, Text, View } from 'react-native';

function pageTitle(data, params) {
  if (typeof data?.title === 'string' && data.title) return data.title;
  return typeof params === 'string' ? params : '';
}

export function useHtmlPageHandler(callback) {
  return useMemo(() => {
    if (typeof callback !== 'function') return undefined;
    return async (node) => {
      const { data, params } = node ?? {};
      if (typeof data?.html !== 'string') {
        console.warn('[Supramark] Invalid HTML page body.');
        return;
      }
      const title = pageTitle(data, params);
      try {
        await callback({ title, html: data.html });
      } catch {
        // Guest errors can contain private page content.
        console.warn('[Supramark] Guest HTML page callback failed.');
      }
    };
  }, [callback]);
}

export function renderHtmlCard({ node, key, styles, onOpenHtmlPage }) {
  if (!onOpenHtmlPage) return null;
  const title = pageTitle(node.data, node.params).trim();
  const color = styles.h2.color ?? '#222329';
  return (
    <Pressable key={key} accessibilityRole="button" accessibilityLabel={title ? `${title}, HTML` : 'HTML'}
      onPress={() => onOpenHtmlPage(node)}
      style={({ pressed }) => ({
        flexDirection: 'row', alignItems: 'center', gap: 12, padding: 12, minHeight: 48,
        borderRadius: 10, borderWidth: 1, borderColor: styles.table.borderColor,
        backgroundColor: styles.codeBlock.backgroundColor, opacity: pressed ? 0.7 : 1,
      })}>
      <Text style={{ color, fontSize: 17, fontWeight: '600' }}>{'</>'}</Text>
      <View style={{ flex: 1, gap: 2 }}>
        <Text numberOfLines={1} style={{ color, fontSize: 15, fontWeight: '600' }}>{title || 'HTML'}</Text>
        {title ? <Text style={{ color, fontSize: 12, opacity: 0.7 }}>HTML</Text> : null}
      </View>
      <Text style={{ color, fontSize: 18, opacity: 0.75 }}>{'\u2197'}</Text>
    </Pressable>
  );
}
