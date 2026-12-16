/**
 * Text Component
 *
 * Default Text component implementation, wrapping React Native Text
 * Uses forwardRef to allow parent components to get native view reference
 */

import React from 'react';
import { Platform, Text as RNText, type TextStyle } from 'react-native';

declare const __DEV__: boolean;
type GuestTextStyle = TextStyle | GuestTextStyle[] | false | null | undefined;
let warnedAboutCursor = false;

// iOS exposes cursor through RCTViewManager, but RCTTextView has no setCursor:.
function withoutCursor(style: GuestTextStyle): GuestTextStyle {
  if (!style || typeof style !== 'object') return style;
  if (Array.isArray(style)) {
    let result = style;
    style.forEach((entry, index) => {
      const next = withoutCursor(entry);
      if (next === entry) return;
      if (result === style) result = style.slice();
      result[index] = next;
    });
    return result;
  }
  if (!('cursor' in style)) return style;
  if (typeof __DEV__ !== 'undefined' && __DEV__ && !warnedAboutCursor) {
    warnedAboutCursor = true;
    console.warn('[Keel] Ignoring unsupported cursor style on iOS Text.');
  }
  const { cursor: _cursor, ...rest } = style;
  return rest;
}

export interface TextProps {
  style?: GuestTextStyle;
  children?: React.ReactNode;
  numberOfLines?: number;
  ellipsizeMode?: 'head' | 'middle' | 'tail' | 'clip';
  selectable?: boolean;
  testID?: string;
  accessible?: boolean;
  accessibilityLabel?: string;
  onPress?: () => void;
  onLongPress?: () => void;
}

export const Text = React.forwardRef<React.ComponentRef<typeof RNText>, TextProps>(
  (
    {
      style,
      children,
      numberOfLines,
      ellipsizeMode,
      selectable,
      testID,
      accessible,
      accessibilityLabel,
      onPress,
      onLongPress,
    },
    ref
  ) => {
    // Wrap callbacks to not pass GestureResponderEvent to Guest
    // The event object contains native references that cannot be serialized across JSI boundary
    return (
      <RNText
        ref={ref}
        style={Platform.OS === 'ios' ? withoutCursor(style) : style}
        numberOfLines={numberOfLines}
        ellipsizeMode={ellipsizeMode}
        selectable={selectable}
        testID={testID}
        accessible={accessible}
        accessibilityLabel={accessibilityLabel}
        onPress={onPress ? () => onPress() : undefined}
        onLongPress={onLongPress ? () => onLongPress() : undefined}
      >
        {children}
      </RNText>
    );
  }
);

Text.displayName = 'Text';

export default Text;
