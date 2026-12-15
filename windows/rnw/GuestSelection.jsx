import React, { useContext, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { GuestKeyboardFocus } from '../../packages/actrium/src/runtime-host/GuestPressable';
import { UIManager, View, findNodeHandle } from 'react-native';
import { DocumentSelectionContext } from '../../packages/actrium/src/runtime-host/DocumentSelectionSurface';
import { createDocumentSelection } from '../../packages/actrium/src/runtime-host/document-selection';

function primaryMouse(event) {
  const { pointerType, button } = event.nativeEvent;
  return pointerType === 'mouse' && button === 0;
}

export function GuestSelectionSurface({ children, writeText }) {
  const view = useRef(null);
  const [keyboard, setKeyboard] = useState(true);
  const pointerDown = useRef(false);
  const available = useRef(false);
  const selection = useMemo(() => createDocumentSelection(selected => { available.current = selected; }), []);

  function onKeyDown(event) {
    const { key, ctrlKey, altKey, shiftKey, metaKey } = event.nativeEvent;
    if (key === 'Tab' && !ctrlKey && !altKey && !metaKey) setKeyboard(true);
    if (available.current && ctrlKey && !altKey && !shiftKey && !metaKey && key?.toLowerCase() === 'c') {
      selection.copy(writeText);
    }
  }

  function endPointer() {
    pointerDown.current = false;
  }

  function focusSelection(event) {
    if (!available.current || !primaryMouse(event)) return;
    const tag = findNodeHandle(view.current);
    if (tag != null) UIManager.dispatchViewManagerCommand(tag, 'focus', []);
  }

  return <DocumentSelectionContext.Provider value={selection}>
    <View ref={view} collapsable={false} focusable enableFocusRing={false} style={{ flex: 1 }} onKeyDown={onKeyDown}
      onFocusCapture={() => {
        // Tab from shell chrome enters the Guest without a local keydown.
        if (!pointerDown.current) setKeyboard(true);
      }}
      onPointerDownCapture={(event) => {
        pointerDown.current = true;
        setKeyboard(false);
        if (primaryMouse(event)) selection.clear();
      }}
      onPointerUpCapture={endPointer} onPointerCancelCapture={endPointer}
      onPointerUp={focusSelection}>
      <GuestKeyboardFocus.Provider value={keyboard}>{children}</GuestKeyboardFocus.Provider>
    </View>
  </DocumentSelectionContext.Provider>;
}

export function useGuestSelection() {
  const surface = useContext(DocumentSelectionContext);
  const selection = useMemo(() => {
    let handle = null;
    return {
      enabled: true,
      toolbar: false,
      onHandleReady(next) {
        if (handle) surface?.update(handle, false);
        handle = next;
      },
      onSelectionChange(range) {
        if (handle) surface?.update(handle, range != null && (
          range.anchor.unitId !== range.focus.unitId || range.anchor.offset !== range.focus.offset
        ));
      },
    };
  }, [surface]);
  useLayoutEffect(() => () => selection.onHandleReady(null), [selection]);
  return selection;
}
