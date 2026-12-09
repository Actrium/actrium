import React from 'react';
import { Platform, Pressable } from 'react-native';

export const GuestPressable = React.forwardRef<
  React.ElementRef<typeof Pressable>,
  React.ComponentPropsWithoutRef<typeof Pressable>
>((props, ref) => (
  <Pressable {...props} {...(Platform.OS === 'windows' && { enableFocusRing: false })} ref={ref} />
));

GuestPressable.displayName = 'GuestPressable';
