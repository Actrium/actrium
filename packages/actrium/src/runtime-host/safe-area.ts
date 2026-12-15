import { StyleSheet, type ViewStyle } from 'react-native';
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

const paddingValue = (value: unknown): number | undefined =>
  typeof value === 'number' && Number.isFinite(value) ? value : undefined;

/**
 * Add safe-area insets on top of the Guest root's existing padding. Writing
 * only the inset edges after the Guest style would reset any other edges the
 * Guest set (for example a horizontal padding when the side insets are zero).
 */
export const addSafeAreaPaddingStyle = (
  style: unknown,
  insets: ResolvedSafeAreaInsets,
): ViewStyle => {
  const flat = (StyleSheet.flatten(style as ViewStyle | ViewStyle[]) ?? {}) as ViewStyle & {
    padding?: number;
    paddingVertical?: number;
    paddingHorizontal?: number;
  };
  const all = paddingValue(flat.padding);
  const vertical = paddingValue(flat.paddingVertical) ?? all;
  const horizontal = paddingValue(flat.paddingHorizontal) ?? all;
  const top = paddingValue(flat.paddingTop) ?? vertical ?? 0;
  const bottom = paddingValue(flat.paddingBottom) ?? vertical ?? 0;
  const left = paddingValue(flat.paddingLeft) ?? paddingValue(flat.paddingStart) ?? horizontal ?? 0;
  const right = paddingValue(flat.paddingRight) ?? paddingValue(flat.paddingEnd) ?? horizontal ?? 0;
  return {
    paddingTop: top + insets.top,
    paddingRight: right + insets.right,
    paddingBottom: bottom + insets.bottom,
    paddingLeft: left + insets.left,
  };
};
