import React, { createContext, useEffect, useMemo } from 'react';
import { DeviceEventEmitter, NativeModules, Platform, View, type GestureResponderEvent } from 'react-native';
import { SelectionScrollContext, useSelectionGestures } from './selection-scroll';
import { createDocumentSelection } from './document-selection';

type DocumentSelectionValue = ReturnType<typeof createDocumentSelection> & {
  writeText(text: string): void;
  toolbar: boolean;
};

export const DocumentSelectionContext = createContext<DocumentSelectionValue | null>(null);

export function useCopyCode() {
  const writeText = React.useContext(DocumentSelectionContext)?.writeText;
  return useMemo(() => writeText && ((code: string) => writeText(code)), [writeText]);
}

export function DocumentSelectionSurface({ tabId, writeText, toolbar = false, children }: {
  tabId: string;
  writeText(text: string): void;
  toolbar?: boolean;
  children: React.ReactNode;
}) {
  const selection = useMemo(() => createDocumentSelection(available => {
    NativeModules.DocumentSelection?.setAvailable?.(tabId, available);
  }), [tabId]);
  const context = useMemo(() => ({ ...selection, writeText, toolbar }), [selection, writeText, toolbar]);
  const { report, handlers } = useSelectionTouches(selection.clear, toolbar);

  useEffect(() => {
    const sub = DeviceEventEmitter.addListener('actriumDocumentSelection', event => {
      if (event?.tabId !== tabId) return;
      if (event.command === 'clear') selection.clear();
      if (event.command === 'copy') selection.copy(writeText);
    });
    return () => {
      sub.remove();
      selection.clear();
    };
  }, [selection, tabId, writeText]);

  return (
    <DocumentSelectionContext.Provider value={context}>
      <SelectionScrollContext.Provider value={report}>
        <View collapsable={false} style={{ flex: 1 }} {...handlers}>{children}</View>
      </SelectionScrollContext.Provider>
    </DocumentSelectionContext.Provider>
  );
}

function useSelectionTouches(clear: () => void, toolbar: boolean) {
  const active = React.useRef(false);
  const pendingTap = React.useRef(false);
  const track = React.useCallback((claimed: boolean) => {
    active.current = claimed;
    if (claimed) pendingTap.current = false;
  }, []);
  const report = useSelectionGestures(track);

  // Leave taps on the built-in toolbar to Supramark.
  if (toolbar) return { report: null, handlers: {} };
  if (Platform.OS !== 'ios') {
    const handlers = {
      onTouchStartCapture(event: GestureResponderEvent) {
        const { button } = event.nativeEvent as { button?: number };
        if (button === undefined || button === 0) clear();
      },
    };
    return { report: null, handlers };
  }

  // A handle can claim the touch before or after capture. Only dismiss
  // on a completed tap that never belonged to a selection gesture.
  const handlers = {
    onTouchStartCapture() { pendingTap.current = !active.current; },
    onTouchMoveCapture() { pendingTap.current = false; },
    onTouchCancelCapture() { pendingTap.current = false; },
    onTouchEnd() {
      if (pendingTap.current) clear();
      pendingTap.current = false;
    },
  };
  return { report, handlers };
}
