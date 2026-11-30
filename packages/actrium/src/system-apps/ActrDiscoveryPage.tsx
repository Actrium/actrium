import React, { useEffect, useState } from 'react';
import { NativeModules, Pressable, ScrollView, StyleSheet, Text, View } from 'react-native';

type Snapshot = {
  realm: string;
  frontType: string;
  frontId: string;
  serviceType: string;
  serviceId?: string;
  dependencies: ServiceDependency[];
};

type ServiceDependency = {
  alias: string;
  actorType: string;
  actorId?: string;
  errorMessage?: string;
};

type RealmTab = { tabId: string; bindingId: string; title: string; realm: string };

type RealmDiscoveryBridge = {
  listDiscoveryTabs: (tabId: string) => Promise<RealmTab[]>;
  discover: (tabId: string, sourceTabId: string, sourceBindingId: string) => Promise<Snapshot>;
};

type Content =
  | { kind: 'tabs'; tabs: RealmTab[] }
  | { kind: 'graph'; snapshot: Snapshot };

type State =
  | { status: 'loading' }
  | { status: 'ready'; content: Content }
  | { status: 'error'; message: string };

function ActorNode({
  label, type, id, missing = 'Not discovered', error,
}: { label: string; type: string; id?: string; missing?: string; error?: string }) {
  return (
    <View style={[styles.node, !id && styles.missingNode]}>
      <Text style={styles.nodeLabel}>{label}</Text>
      <Text selectable style={styles.actorType}>{type}</Text>
      <Text selectable={!!id} style={styles.actorId}>{id ?? missing}</Text>
      {error && <Text selectable style={styles.actorId}>{error}</Text>}
    </View>
  );
}

function ServiceDependencies({ dependencies }: { dependencies: ServiceDependency[] }) {
  if (dependencies.length === 0) {
    return <Text style={styles.graphNote}>No Service dependencies listed in the Realm Profile.</Text>;
  }

  return (
    <View style={styles.dependencies}>
      <View style={styles.branchRoot} />
      {dependencies.map((dependency, index) => (
        <View key={dependency.alias} style={styles.branch}>
          <View
            accessible
            accessibilityLabel={`Realm Profile dependency from Service ACTR to ${dependency.alias}`}
            style={styles.branchConnector}
          >
            <View style={[styles.branchStem, index === dependencies.length - 1 && styles.branchStemEnd]} />
            <View style={styles.branchArrow}>
              <View style={styles.branchLine} />
              <View style={styles.branchArrowhead} />
            </View>
          </View>
          <View style={styles.branchNode}>
            <ActorNode
              label={dependency.alias}
              type={dependency.actorType}
              id={dependency.actorId}
              missing={dependency.errorMessage ? 'Front could not query this type' : 'Not discovered by Front'}
              error={dependency.errorMessage}
            />
          </View>
        </View>
      ))}
      <Text style={styles.graphNote}>Dependencies from Realm Profile · Instance IDs from Front discovery</Text>
    </View>
  );
}

function DependencyGraph({ snapshot }: { snapshot: Snapshot }) {
  return (
    <View style={styles.graph}>
      <ActorNode label="Front ACTR" type={snapshot.frontType} id={snapshot.frontId} />
      <View style={styles.edgeSlot}>
        {snapshot.serviceId && (
          <View accessible accessibilityLabel="Front ACTR depends on Service ACTR" style={styles.edge}>
            <View style={styles.edgeLine} />
            <View style={styles.arrowhead} />
          </View>
        )}
      </View>
      <ActorNode label="Service ACTR" type={snapshot.serviceType} id={snapshot.serviceId} />
      <ServiceDependencies dependencies={snapshot.dependencies} />
    </View>
  );
}

function useDiscoveryContent(tabId: string, source: RealmTab | null) {
  const [state, setState] = useState<State>({ status: 'loading' });
  const [refresh, setRefresh] = useState(0);

  useEffect(() => {
    let active = true;
    const service = NativeModules.RealmService as Partial<RealmDiscoveryBridge> | undefined;
    if (!service?.listDiscoveryTabs || !service.discover) {
      setState({ status: 'error', message: 'ACTR discovery is unavailable in this renderer.' });
      return;
    }
    const request = source
      ? service.discover(tabId, source.tabId, source.bindingId).then<Content>(snapshot => ({ kind: 'graph', snapshot }))
      : service.listDiscoveryTabs(tabId).then<Content>(tabs => ({ kind: 'tabs', tabs }));
    void request.then(
      content => { if (active) setState({ status: 'ready', content }); },
      (error: unknown) => {
        if (active) {
          const message = error instanceof Error ? error.message : 'ACTR discovery failed.';
          setState({ status: 'error', message });
        }
      },
    );
    return () => { active = false; };
  }, [tabId, source, refresh]);

  const reload = () => {
    setState({ status: 'loading' });
    setRefresh(count => count + 1);
  };
  return { state, reload };
}

function RealmTabList({ tabs, onSelect }: { tabs: RealmTab[]; onSelect: (tab: RealmTab) => void }) {
  if (tabs.length === 0) {
    return <Text style={styles.message}>Open a Realm Front tab to discover its ACTRs.</Text>;
  }

  return (
    <View style={styles.tabList}>
      <Text style={styles.listTitle}>Choose a Realm tab</Text>
      {tabs.map(tab => (
        <Pressable key={tab.tabId} accessibilityRole="button" onPress={() => onSelect(tab)} style={styles.tabRow}>
          <Text style={styles.tabTitle}>{tab.title}</Text>
          <Text style={styles.realm}>{tab.realm}</Text>
        </Pressable>
      ))}
    </View>
  );
}

function DiscoveryView({
  tabId, source, onSelect,
}: { tabId: string; source: RealmTab | null; onSelect: (tab: RealmTab | null) => void }) {
  const { state, reload } = useDiscoveryContent(tabId, source);

  return (
    <ScrollView style={styles.page} contentContainerStyle={styles.content}>
      <View style={styles.header}>
        <View style={styles.heading}>
          <Text accessibilityRole="header" style={styles.title}>ACTR Discovery</Text>
          {source && <Text style={styles.realm}>{source.title} · {source.realm}</Text>}
        </View>
        {source && (
          <Pressable accessibilityRole="button" onPress={() => onSelect(null)} style={styles.refresh}>
            <Text style={styles.refreshText}>Realm Tabs</Text>
          </Pressable>
        )}
        <Pressable
          accessibilityRole="button"
          disabled={state.status === 'loading'}
          onPress={reload}
          style={[styles.refresh, state.status === 'loading' && styles.disabled]}
        >
          <Text style={styles.refreshText}>Refresh</Text>
        </Pressable>
      </View>
      {state.status === 'loading' && (
        <Text style={styles.message}>{source ? 'Discovering Service ACTR…' : 'Loading open Realm tabs…'}</Text>
      )}
      {state.status === 'error' && <Text accessibilityRole="alert" style={styles.message}>{state.message}</Text>}
      {state.status === 'ready' && (state.content.kind === 'graph'
        ? <DependencyGraph snapshot={state.content.snapshot} />
        : <RealmTabList tabs={state.content.tabs} onSelect={onSelect} />)}
    </ScrollView>
  );
}

export function ActrDiscoveryPage({ tabId }: { tabId: string }) {
  const [source, setSource] = useState<RealmTab | null>(null);
  return <DiscoveryView key={source?.tabId ?? 'list'} tabId={tabId} source={source} onSelect={setSource} />;
}

const styles = StyleSheet.create({
  page: { flex: 1, backgroundColor: '#17191e' },
  content: { paddingHorizontal: 28, paddingVertical: 28, alignItems: 'center' },
  header: { width: '100%', maxWidth: 680, flexDirection: 'row', alignItems: 'flex-start', gap: 16 },
  heading: { flex: 1 },
  title: { color: '#f2f4f8', fontSize: 23, fontWeight: '600' },
  realm: { color: '#b0b9ca', fontSize: 13, marginTop: 5 },
  refresh: { borderWidth: 1, borderColor: '#536176', borderRadius: 6, paddingHorizontal: 13, paddingVertical: 7 },
  disabled: { opacity: 0.5 },
  refreshText: { color: '#dee7f5', fontSize: 13 },
  message: { width: '100%', maxWidth: 680, color: '#b0b9ca', fontSize: 14, marginTop: 24 },
  tabList: { width: '100%', maxWidth: 680, gap: 8, marginTop: 24 },
  listTitle: { color: '#b0b9ca', fontSize: 13, marginBottom: 4 },
  tabRow: { backgroundColor: '#202735', borderColor: '#4e617e', borderWidth: 1, borderRadius: 8, padding: 14 },
  tabTitle: { color: '#f2f4f8', fontSize: 15, fontWeight: '600' },
  graph: { width: '100%', alignItems: 'center', paddingTop: 40, paddingBottom: 16 },
  node: { width: '100%', maxWidth: 350, padding: 18, borderRadius: 10, borderWidth: 1, borderColor: '#58719c', backgroundColor: '#202735' },
  missingNode: { borderColor: '#4e5665', backgroundColor: '#1e2128' },
  nodeLabel: { color: '#b2c6e5', fontSize: 12, fontWeight: '600' },
  actorType: { color: '#f2f4f8', fontSize: 15, marginTop: 5 },
  actorId: { color: '#aab5c8', fontSize: 12, marginTop: 8 },
  edgeSlot: { height: 46, alignItems: 'center', justifyContent: 'center' },
  edge: { alignItems: 'center' },
  edgeLine: { width: 1, height: 28, backgroundColor: '#90aee0' },
  arrowhead: { width: 0, height: 0, borderLeftWidth: 5, borderRightWidth: 5, borderTopWidth: 7, borderLeftColor: 'transparent', borderRightColor: 'transparent', borderTopColor: '#90aee0' },
  dependencies: { width: '100%', maxWidth: 400 },
  branchRoot: { width: '50%', height: 26, borderRightWidth: 1, borderBottomWidth: 1, borderColor: '#778ba9' },
  branch: { flexDirection: 'row' },
  branchConnector: { width: 30 },
  branchStem: { position: 'absolute', top: 0, bottom: 0, left: 0, width: 1, backgroundColor: '#778ba9' },
  branchStemEnd: { bottom: undefined, height: 26 },
  branchArrow: { position: 'absolute', top: 21, left: 0, right: 4, flexDirection: 'row', alignItems: 'center' },
  branchLine: { flex: 1, height: 1, backgroundColor: '#778ba9' },
  branchArrowhead: { width: 0, height: 0, borderTopWidth: 4, borderBottomWidth: 4, borderLeftWidth: 6, borderTopColor: 'transparent', borderBottomColor: 'transparent', borderLeftColor: '#778ba9' },
  branchNode: { flex: 1, paddingTop: 6, paddingBottom: 6 },
  graphNote: { color: '#aab5c8', fontSize: 12, textAlign: 'center', marginTop: 12 },
});
