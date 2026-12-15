import type { ViewStyle } from 'react-native';
import type { SafeAreaInsets } from './types';

export type ResolvedSafeAreaInsets = Required<SafeAreaInsets>;

export const normalizeSafeAreaInsets = (insets?: SafeAreaInsets): ResolvedSafeAreaInsets => ({
  top: Math.max(0, insets?.top ?? 0),
  right: Math.max(0, insets?.right ?? 0),
  bottom: Math.max(0, insets?.bottom ?? 0),
  left: Math.max(0, insets?.left ?? 0),
});

export const safeAreaPaddingStyle = (insets: ResolvedSafeAreaInsets): ViewStyle => ({
  paddingTop: insets.top,
  paddingRight: insets.right,
  paddingBottom: insets.bottom,
  paddingLeft: insets.left,
});
