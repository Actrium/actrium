import React from 'react';
import { Platform } from 'react-native';
import { FlatList } from 'keel/host/preset';

/** Enables Keel row virtualization; native end-following is a macOS-only patch. */
export const GuestFlatList = React.forwardRef<unknown, Record<string, unknown>>((props, ref) =>
  React.createElement(FlatList as unknown as React.ComponentType<Record<string, unknown>>, {
    ...props,
    ref,
    nativeEndFollowing: Platform.OS === 'macos',
  }));

GuestFlatList.displayName = 'GuestFlatList';
