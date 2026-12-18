import React, { createContext, useContext, useState } from 'react';
import { Platform, PlatformColor, Pressable, View } from 'react-native';

// null delegates focus feedback to RNW. Both boolean values are managed by the Guest surface.
export const GuestFocusContext = createContext<boolean | null>(null);

export const GuestPressable = React.forwardRef<
  React.ElementRef<typeof Pressable>,
  React.ComponentPropsWithoutRef<typeof Pressable>
>((props, ref) => {
  const [focused, setFocused] = useState(false);
  const focusVisible = useContext(GuestFocusContext);
  if (Platform.OS !== 'windows' || focusVisible === null) return <Pressable {...props} ref={ref} />;

  const { children, onFocus, onBlur, ...pressableProps } = props;
  const windowsProps = { enableFocusRing: false };
  const withFocusIndicator = (content: React.ReactNode) => (
    <>
      {content}
      {focusVisible && focused && !props.disabled && (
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
