import React, { createContext, useContext, useState } from 'react';
import { Platform, PlatformColor, Pressable, View, type GestureResponderEvent } from 'react-native';

export const GuestFocusContext = createContext<{
  keyboard: boolean;
  pendingPointerFocus: React.RefObject<GestureResponderEvent['currentTarget'] | null>;
} | null>(null);

export const GuestPressable = React.forwardRef<
  React.ElementRef<typeof Pressable>,
  React.ComponentPropsWithoutRef<typeof Pressable>
>((props, ref) => {
  const [focused, setFocused] = useState(false);
  const focus = useContext(GuestFocusContext);
  if (Platform.OS !== 'windows') return <Pressable {...props} ref={ref} />;

  const { children, onFocus, onBlur, onPress, ...pressableProps } = props;
  const windowsProps = { enableFocusRing: false };
  const withFocusIndicator = (content: React.ReactNode) => (
    <>
      {content}
      {focus?.keyboard && focused && !props.disabled && (
        <View accessible={false} pointerEvents="none" style={{
          position: 'absolute', left: 2, right: 2, top: 2, bottom: 2, borderRadius: 6,
          borderColor: PlatformColor('FocusVisualPrimary'), borderWidth: 2,
        }} />
      )}
    </>
  );

  return (
    <Pressable
      {...pressableProps}
      {...windowsProps}
      ref={ref}
      onPress={(event) => {
        // RNW requests focus on activation. Keyboard and accessibility clicks
        // also call onPress, but only pointer releases have changedTouches.
        if (focus && !focused && event.nativeEvent.changedTouches) {
          focus.pendingPointerFocus.current = event.currentTarget;
        }
        onPress?.(event);
      }}
      onFocus={(event) => {
        if (event.currentTarget === event.target) setFocused(true);
        onFocus?.(event);
      }}
      onBlur={(event) => {
        if (event.currentTarget === event.target) setFocused(false);
        onBlur?.(event);
      }}
    >
      {typeof children === 'function' ? (state) => withFocusIndicator(children(state)) : withFocusIndicator(children)}
    </Pressable>
  );
});

GuestPressable.displayName = 'GuestPressable';
