import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { AppState, type AppStateStatus, NativeEventEmitter, NativeModules, Pressable, ScrollView, StyleSheet, Text, View } from 'react-native';
import {
  effectiveHealth, sameScope, useAssurance,
  type AssuranceBridge, type AssuranceReview, type AssuranceScope,
} from './discovery-assurance';
import {
  discoveredPackages, summarizeDiscovery,
  type DiscoveryConnection, type DiscoverySnapshot, type Inspection, type InstanceLookup,
} from './discovery-graph';
import { DiscoveryTopology, Indicator } from './DiscoveryTopology';
import { DiscoveryDetails } from './DiscoveryDetails';

type ApplicationTab = { tabId: string; bindingId: string; title: string; realm: string; initialSource?: boolean };

export type RealmDiscoveryBridge = {
  listDiscoveryTabs: (tabId: string) => Promise<ApplicationTab[]>;
  discover: (tabId: string, sourceTabId: string, sourceBindingId: string, requestId: number) => Promise<DiscoverySnapshot>;
  subscribeToProgress?: (listener: (event: DiscoveryProgressEvent) => void) => { remove(): void };
} & AssuranceBridge;

export type DiscoveryProgressEvent = { requestId: number; update: DiscoveryProgress }
  | { assurance: AssuranceReview }
  | { topologyChanged: string }
  | { sourceChanged: string }
  | { reentered: string };

type DiscoveryProgress =
  | { kind: 'profile'; snapshot: DiscoverySnapshot }
  | { kind: 'connected'; connection: DiscoveryConnection }
  | { kind: 'instances'; instances: InstanceLookup };
type GraphContent = {
  scope?: AssuranceScope;
  kind: 'graph';
  snapshot: DiscoverySnapshot;
  discovering: boolean;
  renewal?: AssuranceReview;
  error?: string;
};
type Content =
  | { kind: 'tabs'; tabs: ApplicationTab[] }
  | GraphContent;

type State =
  | { status: 'loading' }
  | { status: 'ready'; content: Content }
  | { status: 'error'; message: string };

let nextDiscoveryRequestId = 0;

function applyDiscoveryProgress(state: State, update: DiscoveryProgress): State {
  if (update.kind === 'profile' && state.status !== 'ready') {
    return {
      status: 'ready',
      content: {
        kind: 'graph',
        snapshot: update.snapshot,
        discovering: state.status === 'loading',
        error: state.status === 'error' ? state.message : undefined,
      },
    };
  }
  if (state.status !== 'ready' || state.content.kind !== 'graph' || !state.content.discovering) {
    return state;
  }
  const graph = state.content;
  if (update.kind === 'connected') {
    const snapshot = { ...graph.snapshot, connection: update.connection };
    return { status: 'ready', content: { ...graph, snapshot } };
  }
  if (update.kind === 'instances') {
    const instances = graph.snapshot.instances.filter(result => result.actrType !== update.instances.actrType);
    return { status: 'ready', content: { ...graph, snapshot: { ...graph.snapshot, instances: [...instances, update.instances] } } };
  }
  return state;
}

function discoveryFailed(state: State, error: unknown): State {
  const message = error instanceof Error ? error.message : 'ACTR discovery failed.';
  if (state.status !== 'ready' || state.content.kind !== 'graph') {
    return { status: 'error', message };
  }
  const graph = { ...state.content, discovering: false, error: message };
  if ((error as { code?: string } | null)?.code !== 'discovery_service_changed') {
    return { status: 'ready', content: graph };
  }
  return {
    status: 'ready',
    content: {
      ...graph,
      snapshot: { ...graph.snapshot, connection: undefined, instances: [] },
    },
  };
}

function isVisible(state: AppStateStatus | null): boolean {
  // The macOS renderer runs in a non-activating process.
  return state == null || state === 'active' || state === 'unknown';
}

function useDiscoveryContent({ tabId, source, onSelect, onInitialSource, bridge: service }: DiscoveryProps) {
  const [state, setState] = useState<State>({ status: 'loading' });
  const [refresh, setRefresh] = useState(0);
  const [visible, setVisible] = useState(() => isVisible(AppState.currentState));

  useEffect(() => {
    if (!source) return;
    const subscription = AppState.addEventListener('change', state => setVisible(isVisible(state)));
    return () => subscription.remove();
  }, [source]);

  useEffect(() => {
    if (source && !visible) {
      setState({ status: 'loading' });
      return;
    }
    let active = true;
    if (!service?.listDiscoveryTabs || !service.discover) {
      setState({ status: 'error', message: 'ACTR discovery is unavailable in this renderer.' });
      return;
    }
    const requestId = ++nextDiscoveryRequestId;
    let bindingId = source?.bindingId;
    const onProgress = (event: DiscoveryProgressEvent) => {
      if (!active) return;
      if ('assurance' in event) {
        setState(current => {
          if (current.status !== 'ready' || current.content.kind !== 'graph') return current;
          const graph = current.content;
          if (!graph.scope || !sameScope(event.assurance.source, graph.scope)) return current;
          return { status: 'ready', content: { ...graph, renewal: event.assurance } };
        });
        return;
      }
      if ('requestId' in event) {
        if (source && event.requestId === requestId) {
          setState(current => applyDiscoveryProgress(current, event.update));
        }
        return;
      }
      if ('topologyChanged' in event && source && event.topologyChanged !== bindingId) return;
      if ('sourceChanged' in event && event.sourceChanged !== source?.tabId) return;
      if ('reentered' in event && (!source || event.reentered !== tabId)) return;
      active = false;
      // Keep the application picker usable while a new Front installs its topology.
      if (source) setState({ status: 'loading' });
      setRefresh(n => n + 1);
    };
    const progress = service.subscribeToProgress
      ? service.subscribeToProgress(onProgress)
      : new NativeEventEmitter(NativeModules.RealmService).addListener('realmDiscoveryProgress', onProgress);
    // A retained renderer may have missed a binding replacement.
    void service.listDiscoveryTabs(tabId).then(async tabs => {
      if (!active) return;
      if (!source) {
        const target = tabs.find(tab => tab.initialSource);
        if (target && onInitialSource) return onInitialSource(target);
        setState({ status: 'ready', content: { kind: 'tabs', tabs } });
        return;
      }
      const current = tabs.find(tab => tab.tabId === source.tabId);
      if (!current) return onSelect(null);
      bindingId = current.bindingId;
      const snapshot = await service.discover!(tabId, current.tabId, current.bindingId, requestId);
      const { discoveryId } = snapshot;
      const scope = discoveryId
        ? { tabId, sourceTabId: current.tabId, sourceBindingId: current.bindingId, discoveryId }
        : undefined;
      if (active) setState({ status: 'ready', content: { kind: 'graph', scope, snapshot, discovering: false } });
    }).catch((error: unknown) => {
      if (active) setState(current => discoveryFailed(current, error));
    });
    return () => {
      active = false;
      progress?.remove();
    };
  }, [tabId, source, refresh, service, onSelect, onInitialSource, visible]);

  const reload = () => {
    setState({ status: 'loading' });
    setRefresh(count => count + 1);
  };
  return { state, reload };
}

function ApplicationTabList({ tabs, onSelect }: { tabs: ApplicationTab[]; onSelect: (tab: ApplicationTab) => void }) {
  if (tabs.length === 0) {
    return <Text style={styles.message}>Open an application in a tab to discover its ACTRs.</Text>;
  }

  return (
    <View style={styles.tabList}>
      <Text style={styles.listTitle}>Choose an application tab</Text>
      {tabs.map(tab => (
        <Pressable key={tab.tabId} accessibilityRole="button" onPress={() => onSelect(tab)} style={styles.tabRow}>
          <Text style={styles.tabTitle}>{tab.title}</Text>
          <Text style={styles.applicationId}>{tab.realm}</Text>
        </Pressable>
      ))}
    </View>
  );
}

type DiscoveryProps = {
  tabId: string;
  source: ApplicationTab | null;
  onInitialSource?: (tab: ApplicationTab) => void;
  openOverview?: boolean;
  onSelect: (tab: ApplicationTab | null) => void;
  bridge?: Partial<RealmDiscoveryBridge>;
};

function useGraph(props: DiscoveryProps) {
  const { state, reload } = useDiscoveryContent(props);
  const graph = state.status === 'ready' && state.content.kind === 'graph' ? state.content : undefined;
  const loading = state.status === 'loading' || graph?.discovering === true;
  const error = state.status === 'error' ? state.message : graph?.error;
  const scope = graph?.scope;
  const assurance = useAssurance(scope, props.bridge, graph?.renewal);
  const review = assurance.review;
  const application = effectiveHealth(review?.application, assurance.now);
  const applicationReason = application.unavailableCode ?? assurance.error;
  const graphInvalidated = applicationReason === 'discovery_service_changed' || applicationReason === 'STATE_CHANGED';
  const snapshot = useMemo(() => {
    if (!graph) return;
    if (graphInvalidated) return { ...graph.snapshot, connection: undefined, instances: [] };
    return review?.instances ? { ...graph.snapshot, instances: review.instances } : graph.snapshot;
  }, [graph, graphInvalidated, review?.instances]);
  const packages = useMemo(() => snapshot ? discoveredPackages(snapshot) : [], [snapshot]);
  const summary = summarizeDiscovery(packages, graphInvalidated ? [] : review?.rows ?? [], assurance.now, loading || assurance.checking);
  return { state, reload, loading, error, scope, assurance, application, applicationReason,
    graphInvalidated, snapshot, packages, summary };
}

function DiscoveryView(props: DiscoveryProps) {
  const { source, onSelect, bridge } = props;
  const model = useGraph(props);
  const { state, reload, loading, error, snapshot, packages, scope, assurance, summary, graphInvalidated } = model;
  const [narrow, setNarrow] = useState(false);
  const [panel, setPanel] = useState<{ selection: Inspection; digest?: string } | undefined>(
    props.openOverview ? { selection: { kind: 'Overview' } } : undefined,
  );
  const title = snapshot?.app?.displayName || source?.title || snapshot?.realm || 'ACTR Discovery';
  const currentNode = (selection?: Inspection) => {
    if (graphInvalidated || (selection?.kind !== 'Node' && selection?.kind !== 'Candidate') || !selection.id) return;
    const row = assurance.review?.rows.find(entry => entry.actrId === selection.id);
    return row?.stateDigestHex && (row.validUntilMs ?? 0) > Math.max(assurance.now, Date.now()) ? row : undefined;
  };
  const inspect = (selection?: Inspection) => {
    setPanel(selection ? { selection, digest: currentNode(selection)?.stateDigestHex ?? undefined } : undefined);
  };
  const row = currentNode(panel?.selection);
  const expired = !!panel?.digest && panel.digest !== row?.stateDigestHex;
  const selection = panel?.selection;
  const removed = (selection?.kind === 'Node' || selection?.kind === 'Candidate')
    && !!selection.id && !summary.instanceHealth.has(selection.id);
  const invalid = expired || removed || (graphInvalidated && selection?.kind !== 'Overview');
  useEffect(() => {
    if (invalid) setPanel(undefined);
  }, [invalid]);
  const selected = invalid ? undefined : panel?.selection;

  return (
    <View style={styles.page} onLayout={event => setNarrow(event.nativeEvent.layout.width < 740)}>
      <View style={styles.header}>
        {snapshot ? (
          <Pressable accessibilityRole="button" accessibilityLabel={title + ', application details'}
            testID="inspect-app" onPress={() => inspect({ kind: 'Overview' })} style={styles.heading}>
            <Indicator id="application-status" health={summary.health} checking={summary.checking} />
            <Text accessibilityRole="header" numberOfLines={1} style={styles.title}>{title}</Text>
          </Pressable>
        ) : <Text accessibilityRole="header" style={styles.title}>ACTR Discovery</Text>}
        {source && <Pressable accessibilityRole="button" onPress={() => onSelect(null)} style={styles.refresh}>
          <Text style={styles.refreshText}>Application Tabs</Text>
        </Pressable>}
        <Pressable accessibilityRole="button" disabled={loading} onPress={() => { inspect(); reload(); }}
          style={[styles.refresh, loading && styles.disabled]}>
          <Text style={styles.refreshText}>{loading ? 'Loading…' : 'Refresh'}</Text>
        </Pressable>
      </View>
      {error && !snapshot && <Text accessibilityRole="alert" style={styles.message}>{error}</Text>}
      {snapshot && (
        <View style={styles.main}>
          <DiscoveryTopology packages={packages} connection={snapshot.connection} summary={summary} inspect={inspect} />
          {selected && (
            <View style={narrow ? styles.overlay : styles.side}>
              <DiscoveryDetails key={JSON.stringify(selected)} selection={selected} title={title}
                snapshot={snapshot} packages={packages} summary={summary} inspect={inspect}
                application={model.application} reason={model.applicationReason} error={error}
                discovering={loading} row={row} scope={scope} reviewId={assurance.review?.reviewId} bridge={bridge} />
            </View>
          )}
        </View>
      )}
      {state.status === 'ready' && state.content.kind === 'tabs' && (
        <ScrollView contentContainerStyle={styles.content}>
          <ApplicationTabList tabs={state.content.tabs} onSelect={onSelect} />
        </ScrollView>
      )}
    </View>
  );
}

export function ActrDiscoveryPage({
  tabId, bridge = NativeModules.RealmService as Partial<RealmDiscoveryBridge> | undefined,
}: { tabId: string; bridge?: Partial<RealmDiscoveryBridge> }) {
  const [source, setSource] = useState<ApplicationTab | null>(null);
  const [initial, setInitial] = useState(true);
  const select = useCallback((tab: ApplicationTab | null) => {
    setInitial(false);
    setSource(tab);
  }, []);
  return (
    <DiscoveryView key={source ? source.tabId + '/' + source.bindingId : 'list'}
      tabId={tabId} source={source} onSelect={select} bridge={bridge}
      onInitialSource={initial && !source ? setSource : undefined} openOverview={initial && !!source} />
  );
}

const styles = StyleSheet.create({
  page: { flex: 1, backgroundColor: '#141923' },
  main: { flex: 1, flexDirection: 'row' },
  side: { flexDirection: 'row', width: 350 },
  overlay: { position: 'absolute', top: 0, right: 0, bottom: 0, width: 350, maxWidth: '100%', flexDirection: 'row' },
  content: { padding: 24, alignItems: 'center' },
  header: { padding: 16, flexDirection: 'row', alignItems: 'center', gap: 10, flexWrap: 'wrap',
    borderBottomWidth: 1, borderBottomColor: '#2e394a' },
  heading: { flex: 1, minWidth: 100, flexDirection: 'row', alignItems: 'center', gap: 10, paddingVertical: 6 },
  title: { flex: 1, color: '#f2f4f8', fontSize: 20, fontWeight: '600' },
  applicationId: { color: '#b0b9ca', fontSize: 13, marginTop: 5 },
  refresh: { borderWidth: 1, borderColor: '#455268', borderRadius: 7, paddingHorizontal: 11, paddingVertical: 8 },
  disabled: { opacity: 0.6 },
  refreshText: { color: '#dee7f5', fontSize: 13 },
  message: { color: '#ffaca7', fontSize: 14, padding: 24 },
  tabList: { width: '100%', maxWidth: 780, gap: 8, marginTop: 16 },
  listTitle: { color: '#b0b9ca', fontSize: 13, marginBottom: 4 },
  tabRow: { backgroundColor: '#202735', borderColor: '#4e617e', borderWidth: 1, borderRadius: 8, padding: 14 },
  tabTitle: { color: '#f2f4f8', fontSize: 15, fontWeight: '600' },
});
