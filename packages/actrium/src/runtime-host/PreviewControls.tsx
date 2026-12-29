import React from 'react';
import { Pressable, Text, View } from 'react-native';

export type PreviewControls = {
  accent: string;
  foreground: string;
  border: string;
  fail: () => void;
};

export function Action({ id, label, onPress, color, disabled, title }: {
  id: string; label: string; onPress: () => void; color: string; disabled?: boolean; title?: string;
}) {
  return <Pressable accessibilityRole="button" accessibilityLabel={title ?? label} testID={id}
    disabled={disabled} onPress={onPress} style={({ pressed }) => ({
      alignItems: 'center', justifyContent: 'center', minWidth: 40, minHeight: 44, paddingHorizontal: 9,
      opacity: disabled ? 0.35 : pressed ? 0.6 : 1,
    })}>
    <Text style={{ color, fontSize: label.length === 1 ? 21 : 15, fontWeight: '600' }}>{label}</Text>
  </Pressable>;
}

type Navigation = { index: number; count: number; jump: (index: number) => void };

export function PageNavigation({ navigation, controls, loading = false }: {
  navigation: Navigation; controls: PreviewControls; loading?: boolean;
}) {
  const { accent, foreground } = controls;
  return <>
    <Action id="preview-previous" label="‹" title="Previous page" disabled={loading || navigation.index === 0}
      onPress={() => navigation.jump(navigation.index - 1)} color={accent} />
    <Text testID="preview-page" style={{ color: foreground, fontVariant: ['tabular-nums'] }}>
      {`${navigation.index + 1} / ${navigation.count}`}
    </Text>
    <Action id="preview-next" label="›" title="Next page" disabled={loading || navigation.index + 1 === navigation.count}
      onPress={() => navigation.jump(navigation.index + 1)} color={accent} />
  </>;
}

export function ZoomBar({ zoom, setZoom, controls, navigation }: {
  zoom: number; setZoom: (value: number) => void; controls: PreviewControls;
  navigation?: Navigation;
}) {
  const { accent, border } = controls;
  return <View testID="preview-tools" style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'center',
    borderTopColor: border, borderTopWidth: 1, minHeight: 52 }}>
    {navigation && <>
      <PageNavigation navigation={navigation} controls={controls} />
      <View style={{ width: 1, height: 18, marginHorizontal: 6, backgroundColor: border }} />
    </>}
    <Action id="preview-zoom-out" label="−" title="Zoom out" color={accent}
      disabled={zoom <= 100} onPress={() => setZoom(zoom - 25)} />
    <Action id="preview-fit" label={`${zoom}%`} title="Reset zoom" color={accent} onPress={() => setZoom(100)} />
    <Action id="preview-zoom-in" label="+" title="Zoom in" color={accent}
      disabled={zoom >= 300} onPress={() => setZoom(zoom + 25)} />
  </View>;
}
