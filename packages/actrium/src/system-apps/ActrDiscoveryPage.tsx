import React, { useEffect, useMemo, useRef, useState } from 'react';
import { NativeEventEmitter, NativeModules, Pressable, ScrollView, StyleSheet, Text, View } from 'react-native';
import {
  assuranceError, assuranceReasons, effectiveHealth, summarizeLocalAttach, useAssurance,
  type AssuranceBridge, type AssuranceEvidence, type AssuranceScope, type Health, type NodeHealth,
} from './discovery-assurance';

type Snapshot = {
  realm: string;
  discoveryId?: string;
  frontType: string;
  frontId?: string;
  serviceType: string;
  serviceId?: string;
  dependencies: ServiceDependency[];
};

type ServiceDependency = {
  alias: string;
  actrType: string;
  actrId?: string;
  errorMessage?: string;
};

type RealmTab = { tabId: string; bindingId: string; title: string; realm: string };

type RealmDiscoveryBridge = {
  listDiscoveryTabs: (tabId: string) => Promise<RealmTab[]>;
  discover: (tabId: string, sourceTabId: string, sourceBindingId: string, requestId: number) => Promise<Snapshot>;
} & AssuranceBridge;

type DiscoveryProgress =
  | { kind: 'profile'; snapshot: Snapshot }
  | { kind: 'connected'; frontId: string; serviceId: string }
  | { kind: 'dependencies'; dependencies: ServiceDependency[] };
type GraphContent = {
  kind: 'graph';
  snapshot: Snapshot;
  pendingAliases: ReadonlySet<string>;
  discovering: boolean;
  error?: string;
};
type Content =
  | { kind: 'tabs'; tabs: RealmTab[] }
  | GraphContent;

type State =
  | { status: 'loading' }
  | { status: 'ready'; content: Content }
  | { status: 'error'; message: string };

let nextDiscoveryRequestId = 0;

function ActrNode({
  label, type, id, missing = 'Not discovered', error, health, showDetails,
}: {
  label: string; type: string; id?: string; missing?: string; error?: string;
  health?: Health; showDetails?: () => void;
}) {
  return (
    <View style={[styles.node, !id && styles.missingNode]}>
      <Text style={styles.nodeLabel}>{label}</Text>
      <Text selectable style={styles.actrType}>{type}</Text>
      <Text selectable={!!id} style={styles.actrId}>{id ?? missing}</Text>
      {error && <Text selectable style={styles.actrId}>{error}</Text>}
      {id && health && (
        <View style={styles.nodeHealth}>
          <AssuranceBadge health={health} />
          {showDetails && (
            <Pressable accessibilityRole="button" onPress={showDetails} style={styles.detailButton}>
              <Text style={styles.refreshText}>Details</Text>
            </Pressable>
          )}
        </View>
      )}
      {health?.unavailableCode && assuranceReasons[health.unavailableCode] && (
        <Text style={styles.detailText}>{assuranceReasons[health.unavailableCode]}</Text>
      )}
    </View>
  );
}

type GraphAssurance = { healthFor(id?: string): Health | undefined; openDetails(id?: string): (() => void) | undefined };

function ServiceDependencies({ snapshot, pendingAliases, discovering, healthFor, openDetails }: GraphContent & GraphAssurance) {
  const { dependencies } = snapshot;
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
            <ActrNode
              label={dependency.alias}
              type={dependency.actrType}
              id={dependency.actrId}
              missing={pendingAliases.has(dependency.alias)
                ? (discovering ? 'Discovering…' : 'Not checked')
                : (dependency.errorMessage ? 'Front could not query this type' : 'Not discovered by Front')}
              error={dependency.errorMessage}
              health={healthFor(dependency.actrId)}
              showDetails={openDetails(dependency.actrId)}
            />
          </View>
        </View>
      ))}
      <Text style={styles.graphNote}>Dependencies from Realm Profile · Instance IDs from Front discovery</Text>
    </View>
  );
}

function DependencyGraph(graph: GraphContent & GraphAssurance) {
  const { snapshot, discovering } = graph;
  const missing = discovering ? 'Connecting…' : 'Connection unavailable';
  return (
    <View style={styles.graph}>
      <ActrNode label="Front Actr" type={snapshot.frontType} id={snapshot.frontId} missing={missing}
        health={graph.healthFor(snapshot.frontId)} showDetails={graph.openDetails(snapshot.frontId)} />
      <View style={styles.edgeSlot}>
        <View accessible accessibilityLabel="Realm Profile dependency from Front Actr to Service Actr" style={styles.edge}>
          <View style={styles.edgeLine} />
          <View style={styles.arrowhead} />
        </View>
      </View>
      <ActrNode label="Service Actr" type={snapshot.serviceType} id={snapshot.serviceId} missing={missing}
        health={graph.healthFor(snapshot.serviceId)} showDetails={graph.openDetails(snapshot.serviceId)} />
      <ServiceDependencies {...graph} />
    </View>
  );
}

const assuranceAppearance = {
  VERIFIED_GREEN: { label: 'Verified controlled', color: '#e6fff0', backgroundColor: '#145c38' },
  PRECHECK_GREEN: { label: 'Package precheck passed (Host unverified)', color: '#b8ebc6', backgroundColor: '#263e35' },
  PRECHECK_YELLOW: { label: 'Native workload', color: '#f2d98e', backgroundColor: '#493f28' },
  PRECHECK_RED: { label: 'Permission precheck failed', color: '#ffc3be', backgroundColor: '#503035' },
  UNVERIFIED: { label: 'Pending verification', color: '#c5cddb', backgroundColor: '#343b47' },
};

function AssuranceBadge({ health }: { health: Health }) {
  const appearance = assuranceAppearance[health.status] ?? assuranceAppearance.UNVERIFIED;
  const label = health.unavailableCode === 'MEMBERS_UNCONFIRMED' ? 'Members unconfirmed' : appearance.label;
  return <Text style={[styles.badge, { color: appearance.color, backgroundColor: appearance.backgroundColor }]}>{label}</Text>;
}

type DetailSelection = { actrId: string; digest: string };
type DetailResult = { evidence?: AssuranceEvidence; error?: string; loading?: boolean };

function AssuranceDetails({
  row, detail, close, query,
}: { row: NodeHealth; detail: DetailResult; close(): void; query(): void }) {
  const evidence = detail.evidence;
  return (
    <View style={styles.assuranceDetails}>
      <Text accessibilityRole="header" style={styles.tabTitle}>Actr assurance</Text>
      <Text selectable style={styles.actrId}>{row.actrId}</Text>
      <AssuranceBadge health={row} />
      {row.findings.map(finding => (
        <Text selectable key={finding.code + ':' + (finding.capabilityId ?? '')} style={styles.detailText}>
          {assuranceReasons[finding.code] ?? finding.code}{finding.capabilityId ? ' · ' + finding.capabilityId : ''}
        </Text>
      ))}
      {evidence && (
        <View style={styles.evidence}>
          <Text selectable style={styles.detailText}>{evidence.workloadProfile}{evidence.workloadVersion ? ' · ' + evidence.workloadVersion : ''}</Text>
          <Text selectable style={styles.detailText}>State digest {evidence.stateDigestHex}</Text>
          <Text selectable style={styles.detailText}>Verifier {evidence.verifierUrl}</Text>
          <Text selectable style={styles.detailText}>Valid until {new Date(evidence.expiresAtMs).toLocaleString()}</Text>
          {evidence.requestedCapabilities.map(capability => (
            <Text selectable key={capability.id} style={styles.detailText}>{capability.id}{capability.optional ? ' (optional)' : ''}</Text>
          ))}
          {evidence.components.length > 0 && <Text selectable style={styles.detailText}>Components {evidence.components.join(', ')}</Text>}
        </View>
      )}
      {detail.error && <Text accessibilityRole="alert" style={styles.detailText}>{assuranceReasons[detail.error]}</Text>}
      <View style={styles.nodeHealth}>
        {!evidence && (
          <Pressable accessibilityRole="button" onPress={query} disabled={detail.loading} style={styles.detailButton}>
            <Text style={styles.refreshText}>{detail.loading ? 'Checking access…' : 'Show evidence'}</Text>
          </Pressable>
        )}
        <Pressable accessibilityRole="button" onPress={close} style={styles.detailButton}>
          <Text style={styles.refreshText}>Close</Text>
        </Pressable>
      </View>
    </View>
  );
}

function applyDiscoveryProgress(state: State, update: DiscoveryProgress): State {
  if (update.kind === 'profile' && state.status !== 'ready') {
    return {
      status: 'ready',
      content: {
        kind: 'graph',
        snapshot: update.snapshot,
        discovering: state.status === 'loading',
        pendingAliases: new Set(update.snapshot.dependencies.map(dependency => dependency.alias)),
        error: state.status === 'error' ? state.message : undefined,
      },
    };
  }
  if (state.status !== 'ready' || state.content.kind !== 'graph' || !state.content.discovering) {
    return state;
  }
  const graph = state.content;
  if (update.kind === 'connected') {
    const snapshot = { ...graph.snapshot, frontId: update.frontId, serviceId: update.serviceId };
    return { status: 'ready', content: { ...graph, snapshot } };
  }
  if (update.kind === 'dependencies') {
    const results = new Map(update.dependencies.map(dependency => [dependency.alias, dependency]));
    const pendingAliases = new Set(graph.pendingAliases);
    for (const alias of results.keys()) pendingAliases.delete(alias);
    const dependencies = graph.snapshot.dependencies.map(dependency => results.get(dependency.alias) ?? dependency);
    return { status: 'ready', content: { ...graph, pendingAliases, snapshot: { ...graph.snapshot, dependencies } } };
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
  const dependencies = graph.snapshot.dependencies.map(({ alias, actrType }) => ({ alias, actrType }));
  return {
    status: 'ready',
    content: {
      ...graph,
      snapshot: { ...graph.snapshot, frontId: undefined, serviceId: undefined, dependencies },
      pendingAliases: new Set(dependencies.map(dependency => dependency.alias)),
    },
  };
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
    const requestId = ++nextDiscoveryRequestId;
    const progress = source && new NativeEventEmitter(NativeModules.RealmService).addListener(
      'realmDiscoveryProgress',
      (event: { requestId: number; update: DiscoveryProgress }) => {
        if (active && event.requestId === requestId) {
          setState(current => applyDiscoveryProgress(current, event.update));
        }
      },
    );
    const request = source
      ? service.discover(tabId, source.tabId, source.bindingId, requestId).then<Content>(snapshot => ({
          kind: 'graph', snapshot, pendingAliases: new Set<string>(), discovering: false,
        }))
      : service.listDiscoveryTabs(tabId).then<Content>(tabs => ({ kind: 'tabs', tabs }));
    void request.then(
      content => { if (active) setState({ status: 'ready', content }); },
      (error: unknown) => {
        if (active) setState(current => discoveryFailed(current, error));
      },
    );
    return () => {
      active = false;
      progress?.remove();
    };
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
  const graph = state.status === 'ready' && state.content.kind === 'graph' ? state.content : undefined;
  const loading = state.status === 'loading' || graph?.discovering === true;
  const error = state.status === 'error' ? state.message : graph?.error;
  const bridge = NativeModules.RealmService as Partial<RealmDiscoveryBridge> | undefined;
  const discoveryId = graph?.snapshot.discoveryId;
  const scope = useMemo<AssuranceScope | undefined>(() => source && discoveryId
    ? { tabId, sourceTabId: source.tabId, sourceBindingId: source.bindingId, discoveryId }
    : undefined, [tabId, source, discoveryId]);
  const assurance = useAssurance(scope, bridge);
  const review = assurance.review;
  const [selection, setSelection] = useState<DetailSelection>();
  const [detail, setDetail] = useState<DetailResult>({});
  const detailRequest = useRef(0);
  const latestReview = useRef(review?.reviewId);
  latestReview.current = review?.reviewId;
  const rowFor = (id?: string) => id ? review?.rows.find(row => row.actrId === id) : undefined;
  const isLive = (row?: NodeHealth): row is NodeHealth => !!row?.stateDigestHex
    && (row.validUntilMs ?? 0) > Math.max(assurance.now, Date.now());
  const selectedRow = rowFor(selection?.actrId);
  const visibleDetail = isLive(selectedRow) && selectedRow.stateDigestHex === selection?.digest
    ? selectedRow
    : undefined;
  const closeDetail = () => {
    detailRequest.current += 1;
    setSelection(undefined);
    setDetail({});
  };
  useEffect(() => {
    if (!visibleDetail) closeDetail();
  }, [visibleDetail?.actrId, visibleDetail?.stateDigestHex, discoveryId]);
  const showEvidence = async () => {
    if (!visibleDetail?.stateDigestHex || !scope || !review || !bridge?.queryActrAssuranceDetail) return;
    const request = ++detailRequest.current;
    const reviewId = review.reviewId;
    setDetail({ loading: true });
    try {
      const response = await bridge.queryActrAssuranceDetail({
        ...scope, reviewId, actrId: visibleDetail.actrId, expectedStateDigestHex: visibleDetail.stateDigestHex,
      });
      if (detailRequest.current === request && latestReview.current === reviewId) {
        const evidence = response.evidence;
        if (response.reviewId === reviewId && evidence.actrId === visibleDetail.actrId
          && evidence.stateDigestHex === visibleDetail.stateDigestHex && evidence.expiresAtMs > Date.now()) {
          setDetail({ evidence });
        } else {
          setDetail({ error: 'STATE_CHANGED' });
        }
      }
    } catch (error) {
      if (detailRequest.current === request && latestReview.current === reviewId) {
        setDetail({ error: assuranceError(error) });
      }
    } finally {
      if (detailRequest.current === request) setDetail(current => ({ ...current, loading: false }));
    }
  };
  const graphAssurance: GraphAssurance = {
    healthFor: id => scope ? effectiveHealth(rowFor(id), assurance.now) : undefined,
    openDetails: id => {
      const row = rowFor(id);
      if (!isLive(row) || !row.stateDigestHex) return undefined;
      const chosen = { actrId: row.actrId, digest: row.stateDigestHex };
      return () => {
        detailRequest.current += 1;
        setDetail({});
        setSelection(chosen);
      };
    },
  };
  const application = effectiveHealth(review?.application, assurance.now);
  const applicationReason = application.unavailableCode ?? assurance.error;
  const localAttachSummary = review
    && application.unavailableCode === 'MEMBERS_UNCONFIRMED'
    && graph?.snapshot.frontId
    && graph?.snapshot.serviceId
    ? summarizeLocalAttach(rowFor(graph.snapshot.frontId), rowFor(graph.snapshot.serviceId), assurance.now)
    : undefined;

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
          disabled={loading}
          onPress={reload}
          style={[styles.refresh, loading && styles.disabled]}
        >
          <Text style={styles.refreshText}>Refresh</Text>
        </Pressable>
      </View>
      {state.status === 'loading' && (
        <Text style={styles.message}>{source ? 'Loading Realm Profile…' : 'Loading open Realm tabs…'}</Text>
      )}
      {error && <Text accessibilityRole="alert" style={styles.message}>{error}</Text>}
      {scope && (
        <View style={styles.applicationHealth}>
          <Text style={styles.tabTitle}>Application assurance</Text>
          <AssuranceBadge health={application} />
          {applicationReason && <Text style={styles.detailText}>{assuranceReasons[applicationReason]}</Text>}
          {localAttachSummary && (
            <View style={styles.localAttachSummary}>
              <Text style={styles.listTitle}>Local Attach summary</Text>
              <AssuranceBadge health={localAttachSummary} />
              {localAttachSummary.unavailableCode && assuranceReasons[localAttachSummary.unavailableCode] && (
                <Text style={styles.detailText}>{assuranceReasons[localAttachSummary.unavailableCode]}</Text>
              )}
            </View>
          )}
        </View>
      )}
      {state.status === 'ready' && (state.content.kind === 'graph'
        ? <DependencyGraph {...state.content} {...graphAssurance} />
        : <RealmTabList tabs={state.content.tabs} onSelect={onSelect} />)}
      {visibleDetail && <AssuranceDetails row={visibleDetail} detail={detail} close={closeDetail} query={showEvidence} />}
    </ScrollView>
  );
}

export function ActrDiscoveryPage({ tabId }: { tabId: string }) {
  const [source, setSource] = useState<RealmTab | null>(null);
  return <DiscoveryView key={source ? source.tabId + '/' + source.bindingId : 'list'} tabId={tabId} source={source} onSelect={setSource} />;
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
  applicationHealth: { width: '100%', maxWidth: 680, marginTop: 24, backgroundColor: '#202735', padding: 14, borderRadius: 8, gap: 8 },
  localAttachSummary: { borderTopWidth: 1, borderTopColor: '#344156', paddingTop: 10, marginTop: 4, gap: 6 },
  nodeHealth: { flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 8, marginTop: 8 },
  badge: { alignSelf: 'flex-start', borderRadius: 4, paddingHorizontal: 8, paddingVertical: 4, fontSize: 12 },
  detailButton: { borderColor: '#536176', borderWidth: 1, borderRadius: 6, paddingHorizontal: 9, paddingVertical: 5 },
  assuranceDetails: { width: '100%', maxWidth: 680, padding: 16, borderRadius: 8, marginTop: 12, backgroundColor: '#202735', gap: 8 },
  evidence: { gap: 5, marginVertical: 6 },
  detailText: { color: '#c7d1e0', fontSize: 13 },
  graph: { width: '100%', alignItems: 'center', paddingTop: 40, paddingBottom: 16 },
  node: { width: '100%', maxWidth: 350, padding: 18, borderRadius: 10, borderWidth: 1, borderColor: '#58719c', backgroundColor: '#202735' },
  missingNode: { borderColor: '#4e5665', backgroundColor: '#1e2128' },
  nodeLabel: { color: '#b2c6e5', fontSize: 12, fontWeight: '600' },
  actrType: { color: '#f2f4f8', fontSize: 15, marginTop: 5 },
  actrId: { color: '#aab5c8', fontSize: 12, marginTop: 8 },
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
