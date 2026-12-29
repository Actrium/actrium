import React from 'react';
import { DiagramViewportContext, useDiagramScroll } from './diagram-viewport';
import { Platform } from 'react-native';
import { FlatList } from 'keel/host/preset';
import { SelectionScrollContext, useSelectionScroll } from './selection-scroll';

const PresetFlatList = FlatList as unknown as React.ComponentType<Record<string, unknown>>;

/** Enables Keel row virtualization; native end-following is a macOS-only patch. */
export const GuestFlatList = React.forwardRef<unknown, Record<string, unknown>>((props, ref) => {
  const { locked, report } = useSelectionScroll();
  const { viewport, events } = useDiagramScroll(ref, props, Array.isArray(props.rowIds));
  return (
    <SelectionScrollContext.Provider value={report}>
      <DiagramViewportContext.Provider value={viewport}>
        <PresetFlatList
          {...props}
          {...events}
          scrollEnabled={locked ? false : props.scrollEnabled}
          nativeEndFollowing={Platform.OS === 'macos'}
        />
      </DiagramViewportContext.Provider>
    </SelectionScrollContext.Provider>
  );
});

GuestFlatList.displayName = 'GuestFlatList';
