import React from 'react';
import { NativeModules } from 'react-native';
import {
  ScrollView,
  type ScrollEvent,
  type ScrollViewProps,
} from 'keel/host/preset';
import type { TabConfig } from './types';

type ScrollOffset = { x: number; y: number };
type ScrollOffsets = NonNullable<TabConfig['scrollOffsets']>;
type ReportOffset = (containerId: string, offset: ScrollOffset) => void;

type ScrollRecoveryContextValue = {
  scrollOffsets: ScrollOffsets;
  report?: ReportOffset;
};

export const ScrollRecoveryContext = React.createContext<ScrollRecoveryContextValue | null>(null);

type TabViewStateBridge = {
  reportViewState?: (state: {
    tabId: string;
    scrollOffsets: Record<string, ScrollOffset>;
  }) => void;
};

export const ScrollRecoveryProvider: React.FC<{
  tabId: string;
  scrollOffsets?: ScrollOffsets;
  children: React.ReactNode;
}> = ({ tabId, scrollOffsets, children }) => {
  const value = React.useMemo<ScrollRecoveryContextValue>(() => {
    const bridge = NativeModules.TabModule as TabViewStateBridge | undefined;
    const report = typeof bridge?.reportViewState === 'function'
      ? (containerId: string, offset: ScrollOffset) => {
          try {
            bridge.reportViewState?.({
              tabId,
              scrollOffsets: { [containerId]: offset },
            });
          } catch {
            // Recovery reporting is fire-and-forget and must not break guests.
          }
        }
      : undefined;
    return { scrollOffsets: scrollOffsets ?? {}, report };
    // A snapshot is an initial-mount input. Native reports must not feed it
    // back through appProperties and restart the guest scroll position.
  }, [tabId]);

  return <ScrollRecoveryContext.Provider value={value}>{children}</ScrollRecoveryContext.Provider>;
};

export const RecoverableScrollView = React.forwardRef<
  React.ComponentRef<typeof ScrollView>,
  ScrollViewProps
>(({ onScroll, contentOffset, ...props }, ref) => {
  const recovery = React.useContext(ScrollRecoveryContext);
  const containerId = React.useId();
  const [initialOffset] = React.useState<ScrollOffset | undefined>(
    () => recovery?.scrollOffsets[containerId]
  );
  const latestOffset = React.useRef<ScrollOffset>(initialOffset ?? { x: 0, y: 0 });
  const dirty = React.useRef(false);
  const report = recovery?.report;

  const flush = React.useCallback(() => {
    if (!dirty.current || !report) return;
    report(containerId, latestOffset.current);
    dirty.current = false;
  }, [containerId, report]);

  React.useEffect(() => {
    if (!report) return undefined;
    const timer = setInterval(flush, 2000);
    return () => {
      clearInterval(timer);
      flush();
    };
  }, [flush, report]);

  const handleScroll = React.useCallback((event: ScrollEvent) => {
    const offset = event.nativeEvent.contentOffset;
    if (Number.isFinite(offset.x) && Number.isFinite(offset.y)) {
      latestOffset.current = { x: offset.x, y: offset.y };
      dirty.current = true;
    }
    onScroll?.(event);
  }, [onScroll]);

  return (
    <ScrollView
      {...props}
      ref={ref}
      contentOffset={initialOffset ?? contentOffset}
      onScroll={handleScroll}
    />
  );
});
