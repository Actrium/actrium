import React from 'react';
import { AppRegistry, DeviceEventEmitter, Text, TurboModuleRegistry, View, type TurboModule } from 'react-native';
import { StandaloneGuestApp } from '../../packages/actrium/src/runtime-host/StandaloneGuestApp';
import type { TabConfig } from '../../packages/actrium/src/runtime-host/types';

interface RendererModule extends TurboModule {
  installSandbox(): boolean;
  request(message: string): Promise<string>;
}

type Props = { view: string; tab: TabConfig };

const renderer = TurboModuleRegistry.get<RendererModule>('ActriumRenderer');

function RuntimeApp({ view, tab }: Props) {
  const [bounds, setBounds] = React.useState<{ width: number; height: number }>();
  const [installed] = React.useState(() => renderer?.installSandbox() === true);
  const [bridgeError, setBridgeError] = React.useState('');
  const request = React.useCallback(async (method: string, payload: object) => {
    if (!renderer) throw new Error('The ACTR renderer transport is unavailable.');
    return JSON.parse(await renderer.request(JSON.stringify({ view, method, payload })));
  }, [view]);
  const report = React.useCallback((error?: string) => {
    void renderer?.request(JSON.stringify({ view, method: 'loaded', error })).catch((cause: unknown) => {
      setBridgeError(cause instanceof Error ? cause.message : String(cause));
    });
  }, [view]);
  const nativeModules = React.useMemo(() => ({
    RealmService: {
      call: (_tab: string, route: string, payloadBase64: string, timeoutMs: number) =>
        request('service.call', { route, payloadBase64, timeoutMs }),
      upload: (_tab: string, payload: object) => request('service.upload', payload),
      subscribeServiceStream: (_tab: string, streamId: string) => request('service.stream.register', { streamId }),
      subscribeServiceEvents: (_tab: string, events: string[]) => request('service.events.subscribe', { events }),
      unsubscribeServiceEvents: (_tab: string, subscriptionId: string) => {
        void request('service.events.unsubscribe', { subscriptionId }).catch((cause: unknown) => {
          setBridgeError(cause instanceof Error ? cause.message : String(cause));
        });
      },
      addListener: () => {},
      removeListeners: () => {},
    },
    GuestLocalStorage: {
      perform: (_tab: string, documentId: string, operation: string, inputJson: string) =>
        request('storage.perform', { documentId, operation, inputJson }),
    },
  }), [request]);

  React.useEffect(() => {
    if (!installed) report('The Windows Keel sandbox is unavailable.');
  }, [installed, report]);

  React.useEffect(() => {
    const listener = DeviceEventEmitter.addListener('actriumWindowsEvent', (raw: string) => {
      const event = JSON.parse(raw);
      if (event.view === view) DeviceEventEmitter.emit(event.kind, { ...event.value, tabId: tab.id });
    });
    return () => listener.remove();
  }, [tab.id, view]);

  return (
    <View style={{ flex: 1, backgroundColor: tab.backgroundColor }} onLayout={({ nativeEvent: { layout } }) => {
      const { width, height } = layout;
      if (width > 0 && height > 0) {
        setBounds(current => current?.width === width && current.height === height ? current : { width, height });
      }
    }}>
      {!installed && <Text>The Windows Keel sandbox is unavailable.</Text>}
      {bridgeError !== '' && <Text>{bridgeError}</Text>}
      {installed && bounds && (
        <StandaloneGuestApp
          tab={tab}
          isOverviewMode={false}
          containerWidth={bounds.width}
          containerHeight={bounds.height}
          onLoadState={report}
          nativeModules={nativeModules}
        />
      )}
    </View>
  );
}

AppRegistry.registerComponent('RuntimeApp', () => RuntimeApp);
