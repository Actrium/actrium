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

class GuestErrorBoundary extends React.Component<
  React.PropsWithChildren<{ report: (error: string) => void }>, { error?: string }
> {
  state: { error?: string } = {};

  static getDerivedStateFromError(error: Error) {
    return { error: error.message };
  }

  componentDidCatch(error: Error) {
    this.props.report(error.message);
  }

  render() {
    return this.state.error ? <Text>{this.state.error}</Text> : this.props.children;
  }
}

function RuntimeApp({ view, tab }: Props) {
  const [bounds, setBounds] = React.useState<{ width: number; height: number }>();
  const [installed] = React.useState(() => renderer?.installSandbox() === true);
  const [bridgeError, setBridgeError] = React.useState('');
  const [permissions, setPermissions] = React.useState<{ revision: number; grants: Record<string, string> }>();
  const request = React.useCallback(async (method: string, payload: object) => {
    if (!renderer) throw new Error('The ACTR renderer transport is unavailable.');
    return JSON.parse(await renderer.request(JSON.stringify({ view, method, payload })));
  }, [view]);
  const report = React.useCallback((error?: string) => {
    void renderer?.request(JSON.stringify({ view, method: 'loaded', error })).catch((cause: unknown) => {
      setBridgeError(cause instanceof Error ? cause.message : String(cause));
    });
  }, [view]);
  const capabilitySnapshotJSON = React.useMemo(() => {
    if (!permissions || !tab.capabilitySnapshotJSON) return tab.capabilitySnapshotJSON;
    return JSON.stringify({ ...JSON.parse(tab.capabilitySnapshotJSON), ...permissions });
  }, [tab.capabilitySnapshotJSON, permissions]);
  const nativeModules = React.useMemo(() => ({
    CapabilityPermission: {
      requestGrant: async (_tab: string, capability: string) => {
        const updated = await request('permission.request', { capability });
        setPermissions(previous => previous && previous.revision >= updated.revision ? previous : updated);
      },
    },
    Clipboard: {
      setString: (text: string) => request('clipboard.write', { text }),
    },
    TabTitle: {
      setTitle: (title: string) => request('tab.title', { title }),
    },
    GuestImage: {
      resolve: (path: string) => request('asset.image', { path }),
    },
    GuestMenu: {
      show: (_tab: string, _generation: number, menu: string) => request('menu.show', JSON.parse(menu)),
    },
    GuestFileImport: {
      pick: (_tab: string, _generation: number, source: string, accept: string[], multiple: boolean) =>
        request('file.pick', { source, accept, multiple }),
      pickCached: (_tab: string, _generation: number, source: string, accept: string[], multiple: boolean) =>
        request('file.pick', { source, accept, multiple, cache: true }),
      cachedAttachment: (_tab: string, _generation: number, action: string, fileId: string) =>
        request('file.cached', { action, fileId }),
    },
    GuestFileExport: {
      save: (_tab: string, _generation: number, name: string, base64: string) =>
        request('file.save', { name, base64 }),
    },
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
        <GuestErrorBoundary report={report}>
          <StandaloneGuestApp
            tab={{ ...tab, capabilitySnapshotJSON }}
            isOverviewMode={false}
            containerWidth={bounds.width}
            containerHeight={bounds.height}
            onLoadState={report}
            nativeModules={nativeModules}
          />
        </GuestErrorBoundary>
      )}
    </View>
  );
}

AppRegistry.registerComponent('RuntimeApp', () => RuntimeApp);
