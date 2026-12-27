import React from 'react';
import { Image, Platform, requireNativeComponent, View, PixelRatio } from 'react-native';
import { encodeBase64 } from './base64';

const NativeBitmap = Platform.OS === 'windows' ? null : requireNativeComponent('ActriumSvg');
const fill = { width: '100%', height: '100%' };

function WindowsBitmap({ xml, align, failed }) {
  const [size, setSize] = React.useState();
  const encoded = React.useMemo(() => {
    const bytes = encodeURIComponent(xml).replace(/%([A-F0-9]{2})/g, (_, hex) =>
      String.fromCharCode(parseInt(hex, 16)));
    return encodeBase64(Uint8Array.from(bytes, ch => ch.charCodeAt(0)));
  }, [xml]);
  const onLayout = React.useCallback(({ nativeEvent: { layout } }) => {
    const { width, height } = layout;
    if (width > 0 && height > 0) setSize({ width, height });
  }, []);
  const uri = 'actrium-diagram:' + align + '/' + Math.round(PixelRatio.get() * 1000) + '/' + encoded;
  return <View style={fill} onLayout={onLayout}>
    {size && <Image source={{ uri, ...size }} style={fill} resizeMode="stretch" onError={failed} />}
  </View>;
}

export function DiagramBitmap({ xml, align, children }) {
  const [rejected, setRejected] = React.useState(null);
  const failed = React.useCallback(() => setRejected(xml), [xml]);
  if (rejected === xml) return children;
  if (!NativeBitmap) return <WindowsBitmap xml={xml} align={align} failed={failed} />;
  return <NativeBitmap style={fill} xml={xml} align={align} onRasterError={failed} />;
}
