import React, { useContext, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { GuestFocusContext } from '../../packages/actrium/src/runtime-host/GuestPressable';
import { UIManager, View, findNodeHandle } from 'react-native';
import { DocumentSelectionContext } from '../../packages/actrium/src/runtime-host/DocumentSelectionSurface';
import { createDocumentSelection } from '../../packages/actrium/src/runtime-host/document-selection';

function primaryMouse(event) {
  const { pointerType, button } = event.nativeEvent;
  return pointerType === 'mouse' && button === 0;
}

export function GuestSelectionSurface({ children, writeText }) {
  const view = useRef(null);
  const [focusVisible, setFocusVisible] = useState(false);
  const available = useRef(false);
  const [copyFocus, setCopyFocus] = useState(false);
  const selection = useMemo(() => createDocumentSelection(selected => {
    available.current = selected;
    if (!selected) setCopyFocus(false);
  }), []);
  const context = useMemo(() => ({ ...selection, writeText, toolbar: false }), [selection, writeText]);

  function onKeyDown(event) {
    const { key, ctrlKey, altKey, shiftKey, metaKey } = event.nativeEvent;
    if (key === 'Tab' && !ctrlKey && !altKey && !metaKey) {
      // Tabbing around a single control need not dispatch another focus event.
      setFocusVisible(true);
    }
    if (available.current && ctrlKey && !altKey && !shiftKey && !metaKey && key?.toLowerCase() === 'c') {
      selection.copy(writeText);
    }
  }

  function focusSelection(event) {
    if (available.current && primaryMouse(event)) setCopyFocus(true);
  }

  // An always-focusable wrapper would consume the first Tab before any Guest control.
  useLayoutEffect(() => {
    if (!copyFocus || !available.current) return;
    const tag = findNodeHandle(view.current);
    if (tag != null) UIManager.dispatchViewManagerCommand(tag, 'focus', []);
  }, [copyFocus]);

  return <DocumentSelectionContext.Provider value={context}>
    <View ref={view} collapsable={false} focusable={copyFocus} enableFocusRing={false} style={{ flex: 1 }} onKeyDown={onKeyDown}
      onBlur={event => {
        if (event.target === event.currentTarget) setCopyFocus(false);
      }}
      onFocusCapture={event => setFocusVisible(event.nativeEvent?.focusVisible === true)}
      onPointerDownCapture={(event) => {
        setFocusVisible(false);
        if (primaryMouse(event)) selection.clear();
      }}
      onPointerUp={focusSelection}>
      <GuestFocusContext.Provider value={focusVisible}>{children}</GuestFocusContext.Provider>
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
