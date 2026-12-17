import React, { createContext, useEffect, useMemo } from 'react';
import { DeviceEventEmitter, NativeModules, View, type GestureResponderEvent } from 'react-native';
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

  // The built-in toolbar lives inside this surface. Capture-phase clearing
  // would dismiss it before its Copy button receives the press, so the
  // selection root owns tap-to-clear behavior while the toolbar is enabled.
  const capture = toolbar ? {} : {
    onTouchStartCapture(event: GestureResponderEvent) {
      const { button } = event.nativeEvent as { button?: number };
      // Touch events do not carry a mouse button; clear for touch as well as
      // the primary mouse button when using native selection commands.
      if (button === undefined || button === 0) selection.clear();
    },
  };
  return (
    <DocumentSelectionContext.Provider value={context}>
      <View collapsable={false} style={{ flex: 1 }} {...capture}>{children}</View>
    </DocumentSelectionContext.Provider>
  );
}
