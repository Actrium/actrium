import React from 'react';
import { ScrollViewportContext, useScrollViewport } from './scroll-viewport';
import { Platform } from 'react-native';
import { FlatList } from 'keel/host/preset';
import { SelectionScrollContext, useSelectionScroll } from './selection-scroll';

const PresetFlatList = FlatList as unknown as React.ComponentType<Record<string, unknown>>;

/** Enables Keel row virtualization; native end-following is a macOS-only patch. */
export const GuestFlatList = React.forwardRef<unknown, Record<string, unknown>>((props, ref) => {
  const macOS = Platform.OS === 'macos';
  const { locked, report } = useSelectionScroll();
  const { viewport, events, hasDeferredContent } = useScrollViewport(
    ref, props, Array.isArray(props.rowIds), macOS,
  );
  return (
    <SelectionScrollContext.Provider value={report}>
      <ScrollViewportContext.Provider value={viewport}>
        <PresetFlatList
          {...props}
          {...events}
          scrollEnabled={locked ? false : props.scrollEnabled}
          windowedRows={macOS || Platform.OS === 'ios' || Platform.OS === 'android'}
          retainedRowLimit={hasDeferredContent ? 4 : 0}
          unmeasuredRowLimit={hasDeferredContent ? 2 : undefined}
          nativeEndFollowing={macOS}
        />
      </ScrollViewportContext.Provider>
    </SelectionScrollContext.Provider>
  );
});

GuestFlatList.displayName = 'GuestFlatList';
