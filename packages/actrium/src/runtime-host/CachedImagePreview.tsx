import React from 'react';
import { ActivityIndicator, Image, ScrollView, View } from 'react-native';
import type { PreviewControls } from './PreviewControls';
import { ZoomBar } from './PreviewControls';

/** Image content only. The parent owns the title, actions, errors and dismissal. */
export function CachedImagePreview({ uri, controls }: { uri: string; controls: PreviewControls }) {
  const [loaded, setLoaded] = React.useState(false);
  const [zoom, setZoom] = React.useState(100);
  const [size, setSize] = React.useState({ width: 0, height: 0 });
  const width = size.width * zoom / 100;
  const height = size.height * zoom / 100;
  return <>
    <View style={{ flex: 1 }} onLayout={event => setSize(event.nativeEvent.layout)}>
      {!loaded && <ActivityIndicator color={controls.accent} style={{
        position: 'absolute', left: 0, right: 0, top: 0, bottom: 0,
      }} />}
      <ScrollView horizontal contentContainerStyle={{ width }}>
        <ScrollView style={{ width, height: size.height }}>
          <Image source={{ uri }} resizeMode="contain" style={{ width, height }}
            accessibilityLabel="Original image" onLoad={() => setLoaded(true)} onError={controls.fail} />
        </ScrollView>
      </ScrollView>
    </View>
    <ZoomBar zoom={zoom} setZoom={setZoom} controls={controls} />
  </>;
}
