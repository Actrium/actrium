import React, { useCallback, useContext, useLayoutEffect, useMemo, useRef } from 'react';
import { UIManager, View, findNodeHandle } from 'react-native';
import { SelectionRoot } from '@goaskaway/supramark-rn-selection';
import { DocumentSelectionContext } from '../../packages/actrium/src/runtime-host/DocumentSelectionSurface';
import { createDocumentSelection } from '../../packages/actrium/src/runtime-host/document-selection';

function primaryMouse(event) {
  const { pointerType, button } = event.nativeEvent;
  return pointerType === 'mouse' && button === 0;
}

export function GuestSelectionSurface({ children, writeText }) {
  const view = useRef(null);
  const available = useRef(false);
  const selection = useMemo(() => createDocumentSelection(selected => { available.current = selected; }), []);

  function onKeyDown(event) {
    const { key, ctrlKey, altKey, shiftKey, metaKey } = event.nativeEvent;
    if (available.current && ctrlKey && !altKey && !shiftKey && !metaKey && key?.toLowerCase() === 'c') {
      selection.copy(writeText);
    }
  }

  function focusSelection(event) {
    if (!available.current || !primaryMouse(event)) return;
    const tag = findNodeHandle(view.current);
    if (tag != null) UIManager.dispatchViewManagerCommand(tag, 'focus', []);
  }

  return <DocumentSelectionContext.Provider value={selection}>
    <View ref={view} collapsable={false} focusable enableFocusRing={false} style={{ flex: 1 }} onKeyDown={onKeyDown}
      onPointerDownCapture={(event) => { if (primaryMouse(event)) selection.clear(); }}
      onPointerUp={focusSelection}>
      {children}
    </View>
  </DocumentSelectionContext.Provider>;
}

export function GuestSelectionDocument({ markdown, units, children }) {
  const surface = useContext(DocumentSelectionContext);
  const handle = useRef(null);
  const previousMarkdown = useRef(markdown);

  const handleRef = useCallback((next) => {
    if (handle.current) surface?.update(handle.current, false);
    handle.current = next;
  }, [surface]);

  const onSelectionChange = useCallback((range) => {
    if (!handle.current) return;
    const selected = range != null && (range.anchor.unitId !== range.focus.unitId || range.anchor.offset !== range.focus.offset);
    surface?.update(handle.current, selected);
  }, [surface]);

  useLayoutEffect(() => {
    if (!markdown.startsWith(previousMarkdown.current)) handle.current?.clearSelection();
    previousMarkdown.current = markdown;
  }, [markdown]);

  return <SelectionRoot units={units} handleRef={handleRef} onSelectionChange={onSelectionChange} toolbar={false}>
    {children}
  </SelectionRoot>;
}
