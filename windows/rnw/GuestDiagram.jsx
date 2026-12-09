import React, { createContext, useContext, useEffect, useState } from 'react';
import { Image, Text, View } from 'react-native';

export const GuestDiagramContext = createContext(null);

function useDiagramImage(markdown, displayMath, dark) {
  const render = useContext(GuestDiagramContext);
  const [result, setResult] = useState(null);

  useEffect(() => {
    if (!render || !markdown.trim()) return;
    let current = true;
    const source = { markdown, displayMath, dark };
    render(source).then(
      (image) => { if (current) setResult({ ...source, image }); },
      (error) => { if (current) setResult({ ...source, error: error instanceof Error ? error.message : String(error) }); },
    );
    return () => { current = false; };
  }, [render, markdown, displayMath, dark]);

  return result && result.markdown === markdown && result.displayMath === displayMath && result.dark === dark ? result : null;
}

export function GuestInlineMath({ value, fontSize, colors }) {
  const result = useDiagramImage(value, false, colors.dark);
  if (!result?.image) {
    return <Text style={{ fontFamily: 'Consolas', backgroundColor: colors.code }}
      accessibilityHint={result?.error}>{value}</Text>;
  }

  const { uri, width, height } = result.image;
  const inlineHeight = Math.ceil(fontSize * 1.2);
  return <Image source={{ uri }} style={{ width: Math.ceil(width * inlineHeight / height), height: inlineHeight }}
    resizeMode="contain" accessibilityLabel={`Formula: ${value}`} />;
}

export function GuestDiagram({ markdown, engine, fallback, textStyle, displayMath, dark }) {
  const diagram = useDiagramImage(markdown, displayMath, dark);
  const [availableWidth, setAvailableWidth] = useState(0);
  const image = diagram?.image;
  const scale = image && Math.min(1, availableWidth / image.width);
  const label = displayMath ? `Formula: ${markdown}` : `${engine} diagram`;
  return <View onLayout={({ nativeEvent }) => setAvailableWidth(nativeEvent.layout.width)}>
    {image && scale > 0 ? (
      <Image source={{ uri: image.uri }} style={{ width: image.width * scale, height: image.height * scale }}
        resizeMode="contain" accessibilityLabel={label} />
    ) : (
      <>
        {diagram?.error && <Text selectable style={textStyle}>Could not render {engine}: {diagram.error}</Text>}
        {fallback}
      </>
    )}
  </View>;
}
