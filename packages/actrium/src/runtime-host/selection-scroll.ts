import React from 'react';

type ReportGesture = (source: symbol, active: boolean) => void;

export const SelectionScrollContext = React.createContext<ReportGesture | null>(null);

// Each document reports only to its ancestors. Releasing one document
// must not unlock a container while another gesture is still active.
export function useSelectionGestures(onChange: (active: boolean) => void) {
  const parent = React.useContext(SelectionScrollContext);
  const sources = React.useRef(new Set<symbol>());
  return React.useCallback<ReportGesture>((source, active) => {
    if (active) sources.current.add(source);
    else sources.current.delete(source);
    onChange(sources.current.size > 0);
    parent?.(source, active);
  }, [onChange, parent]);
}

export function useSelectionScroll() {
  const [locked, setLocked] = React.useState(false);
  const report = useSelectionGestures(setLocked);
  return { locked, report };
}
