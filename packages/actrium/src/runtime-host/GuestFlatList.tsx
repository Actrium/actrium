import React from 'react';
import { Platform } from 'react-native';
import { FlatList } from 'keel/host/preset';
import { SelectionScrollContext, useSelectionScroll } from './selection-scroll';

const PresetFlatList = FlatList as unknown as React.ComponentType<Record<string, unknown>>;

/** Enables Keel row virtualization; native end-following is a macOS-only patch. */
export const GuestFlatList = React.forwardRef<unknown, Record<string, unknown>>((props, ref) => {
  const { locked, report } = useSelectionScroll();
  return (
    <SelectionScrollContext.Provider value={report}>
      <PresetFlatList
        {...props}
        ref={ref}
        scrollEnabled={locked ? false : props.scrollEnabled}
        nativeEndFollowing={Platform.OS === 'macos'}
      />
    </SelectionScrollContext.Provider>
  );
});

GuestFlatList.displayName = 'GuestFlatList';
