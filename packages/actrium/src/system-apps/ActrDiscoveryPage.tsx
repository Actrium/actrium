import React, { useEffect, useMemo, useRef, useState } from 'react';
import { NativeEventEmitter, NativeModules, Pressable, ScrollView, StyleSheet, Text, View } from 'react-native';
import {
  assuranceError, assuranceReasons, effectiveHealth, useAssurance,
  type AssuranceBridge, type AssuranceEvidence, type AssuranceScope, type Health, type NodeHealth,
} from './discovery-assurance';
import {
  discoveredPackages, summarizeDiscovery,
  type DiscoveryConnection, type DiscoverySnapshot, type InstanceLookup,
} from './discovery-graph';
import { DiscoveryTopology, type Inspection } from './DiscoveryTopology';
import { DiscoveryDetails } from './DiscoveryDetails';

type RealmTab = { tabId: string; bindingId: string; title: string; realm: string };

export type RealmDiscoveryBridge = {
  listDiscoveryTabs: (tabId: string) => Promise<RealmTab[]>;
  discover: (tabId: string, sourceTabId: string, sourceBindingId: string, requestId: number) => Promise<DiscoverySnapshot>;
  subscribeToProgress?: (listener: (event: DiscoveryProgressEvent) => void) => { remove(): void };
} & AssuranceBridge;

export type DiscoveryProgressEvent = { requestId: number; update: DiscoveryProgress };

type DiscoveryProgress =
  | { kind: 'profile'; snapshot: DiscoverySnapshot }
  | { kind: 'connected'; connection: DiscoveryConnection }
  | { kind: 'instances'; instances: InstanceLookup };
type GraphContent = {
  kind: 'graph';
  snapshot: DiscoverySnapshot;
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

function ActrNode({ id, connected, health, showDetails, inspect }: {
  id: string; connected: boolean; inspect: () => void; health?: Health; showDetails?: () => void;
}) {
  return (
    <View style={styles.node}>
      <Pressable accessibilityRole="button" onPress={inspect}>
        <Text style={styles.listTitle}>{connected ? 'Authenticated endpoint' : 'Discovered by type'}</Text>
        <Text numberOfLines={1} ellipsizeMode="middle" style={styles.actrId}>{id}</Text>
      </Pressable>
      {health && (
        <View style={styles.nodeHealth}>
          <AssuranceBadge health={health} />
          {showDetails && (
            <Pressable accessibilityRole="button" accessibilityLabel={`Details for ${id}`} onPress={showDetails} style={styles.detailButton}>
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

type GraphAssurance = { healthFor(id: string): Health | undefined; openDetails(id: string): (() => void) | undefined };

const assuranceAppearance = {
  VERIFIED_GREEN: { label: 'Verified controlled', color: '#e6fff0', backgroundColor: '#145c38' },
  PRECHECK_GREEN: { label: 'Package precheck passed (Host unverified)', color: '#b8ebc6', backgroundColor: '#263e35' },
  PRECHECK_YELLOW: { label: 'Native workload', color: '#f2d98e', backgroundColor: '#493f28' },
  PRECHECK_RED: { label: 'Permission precheck failed', color: '#ffc3be', backgroundColor: '#503035' },
  UNVERIFIED: { label: 'Unverified', color: '#c5cddb', backgroundColor: '#343b47' },
};

function AssuranceBadge({ health, label }: { health: Health; label?: string }) {
  const appearance = assuranceAppearance[health.status] ?? assuranceAppearance.UNVERIFIED;
  const fallback = health.unavailableCode === 'MEMBERS_UNCONFIRMED' ? 'Members unconfirmed' : appearance.label;
  return <Text style={[styles.badge, { color: appearance.color, backgroundColor: appearance.backgroundColor }]}>{label ?? fallback}</Text>;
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

function useDiscoveryContent(
  tabId: string, source: RealmTab | null, service: Partial<RealmDiscoveryBridge> | undefined,
) {
  const [state, setState] = useState<State>({ status: 'loading' });
  const [refresh, setRefresh] = useState(0);

  useEffect(() => {
    let active = true;
    if (!service?.listDiscoveryTabs || !service.discover) {
      setState({ status: 'error', message: 'ACTR discovery is unavailable in this renderer.' });
      return;
    }
    const requestId = ++nextDiscoveryRequestId;
    const onProgress = (event: DiscoveryProgressEvent) => {
      if (active && event.requestId === requestId) {
        setState(current => applyDiscoveryProgress(current, event.update));
      }
    };
    const progress = source && (service.subscribeToProgress
      ? service.subscribeToProgress(onProgress)
      : new NativeEventEmitter(NativeModules.RealmService).addListener('realmDiscoveryProgress', onProgress));
    const request = source
      ? service.discover(tabId, source.tabId, source.bindingId, requestId).then<Content>(snapshot => ({
          kind: 'graph', snapshot, discovering: false,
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
  }, [tabId, source, refresh, service]);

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

type DiscoveryProps = {
  tabId: string;
  source: RealmTab | null;
  onSelect: (tab: RealmTab | null) => void;
  bridge?: Partial<RealmDiscoveryBridge>;
};

function useGraph({ tabId, source, bridge }: DiscoveryProps) {
  const { state, reload } = useDiscoveryContent(tabId, source, bridge);
  const graph = state.status === 'ready' && state.content.kind === 'graph' ? state.content : undefined;
  const loading = state.status === 'loading' || graph?.discovering === true;
  const error = state.status === 'error' ? state.message : graph?.error;
  const discoveryId = graph?.snapshot.discoveryId;
  const scope = useMemo<AssuranceScope | undefined>(() => source && discoveryId
    ? { tabId, sourceTabId: source.tabId, sourceBindingId: source.bindingId, discoveryId }
    : undefined, [tabId, source, discoveryId]);
  const assurance = useAssurance(scope, bridge);
  const review = assurance.review;
  const application = effectiveHealth(review?.application, assurance.now);
  const applicationReason = application.unavailableCode ?? assurance.error;
  const graphInvalidated = applicationReason === 'discovery_service_changed' || applicationReason === 'STATE_CHANGED';
  const snapshot = graphInvalidated && graph
    ? { ...graph.snapshot, connection: undefined, instances: [] }
    : graph?.snapshot;
  const packages = snapshot ? discoveredPackages(snapshot) : [];
  const summary = summarizeDiscovery(packages, graphInvalidated ? [] : review?.rows ?? [], assurance.now);
  return { state, reload, graph, loading, error, scope, assurance, application, applicationReason,
    graphInvalidated, snapshot, packages, summary };
}

type Graph = ReturnType<typeof useGraph>;

function useInspection({ assurance, scope, graphInvalidated, graph }: Graph) {
  const { review } = assurance;
  const discoveryId = scope?.discoveryId;
  const rows = new Map(review?.rows.map(row => [row.actrId, row]));
  const scroll = useRef<ScrollView>(null);
  const [inspection, setInspection] = useState<Inspection | null>();
  const panelY = useRef(0);
  const hasGraph = !!graph;
  useEffect(() => {
    if (!hasGraph) setInspection(undefined);
  }, [hasGraph]);
  const [selection, setSelection] = useState<DetailSelection>();
  const [detail, setDetail] = useState<DetailResult>({});
  const detailRequest = useRef(0);
  const latestReview = useRef(review?.reviewId);
  latestReview.current = review?.reviewId;
  const rowFor = (id?: string) => id && !graphInvalidated ? rows.get(id) : undefined;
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
  function inspect(value?: Inspection) {
    setInspection(value ?? null);
    closeDetail();
    if (value) scroll.current?.scrollTo({ y: panelY.current, animated: true });
  }
  useEffect(() => {
    if (!visibleDetail) closeDetail();
  }, [visibleDetail?.actrId, visibleDetail?.stateDigestHex, discoveryId]);
  const graphAssurance: GraphAssurance = {
    healthFor: id => scope ? effectiveHealth(rowFor(id), assurance.now) : undefined,
    openDetails: id => {
      const row = rowFor(id);
      if (!isLive(row) || !row.stateDigestHex) return undefined;
      const chosen = { actrId: row.actrId, digest: row.stateDigestHex };
      return () => {
        inspect({ kind: 'Instance', id });
        setSelection(chosen);
      };
    },
  };

  return { scroll, panelY, inspect, inspection, graphAssurance, visibleDetail, detail, closeDetail,
    detailRequest, latestReview, setDetail };
}

type Panel = ReturnType<typeof useInspection>;

function evidenceQuery({ scope, assurance: { review } }: Graph, panel: Panel, bridge?: DiscoveryProps['bridge']) {
  const { visibleDetail, detailRequest, latestReview, setDetail } = panel;
  return async () => {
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
}

function Precheck({ model, panel }: { model: Graph; panel: Panel }) {
  const { summary, scope, application, applicationReason, packages: { length: packageCount } } = model;
  const { inspect, graphAssurance } = panel;
  const noVerifier = applicationReason === 'VERIFIER_NOT_CONFIGURED';
  return (
    <View style={styles.applicationHealth}>
      <Pressable accessibilityRole="button" onPress={() => inspect({ kind: 'Overview' })}>
        <Text accessibilityRole="header" style={styles.tabTitle}>Application precheck</Text>
      </Pressable>
      {noVerifier && summary.health.status === 'UNVERIFIED' ? (
        <AssuranceBadge health={summary.health} label="Verifier not configured" />
      ) : <AssuranceBadge health={summary.health} />}
      {noVerifier && (
        <View style={{ gap: 4 }}>
          <Text style={styles.detailText}>{assuranceReasons.VERIFIER_NOT_CONFIGURED}</Text>
          {model.snapshot?.connection && (
            <Text style={styles.detailText}>The connection is authenticated. Package permissions are a separate check.</Text>
          )}
        </View>
      )}
      <Text style={styles.detailText}>
        {summary.coveredPackages}/{packageCount} packages covered · {summary.currentConclusions}/{summary.totalInstances} instances with signed conclusions
      </Text>
      {summary.red.map(({ id, packageReference }) => (
        <Pressable key={id} accessibilityRole="button" onPress={graphAssurance.openDetails(id)} style={styles.findingButton}>
          <Text style={styles.refreshText}>View finding · {packageReference} · {id}</Text>
        </Pressable>
      ))}
      {scope && !noVerifier && (
        <View style={styles.membership}>
          <Text style={styles.listTitle}>Verifier application assurance</Text>
          <AssuranceBadge health={application} />
          {applicationReason && applicationReason !== 'MEMBERS_UNCONFIRMED' && (
            <Text style={styles.detailText}>{assuranceReasons[applicationReason]}</Text>
          )}
        </View>
      )}
    </View>
  );
}

function GraphContentView({ model, panel, bridge }: { model: Graph; panel: Panel; bridge?: DiscoveryProps['bridge'] }) {
  const { graph, snapshot, packages, summary } = model;
  const { inspect, inspection, panelY, graphAssurance, visibleDetail, detail, closeDetail } = panel;
  if (!graph || !snapshot) return null;
  const showEvidence = evidenceQuery(model, panel, bridge);
  const failed = graph.error || summary.red.length || packages.some(item => item.lookup?.errorMessage);
  const selected = inspection === undefined && failed ? { kind: 'Overview' as const } : inspection ?? undefined;
  return (
    <>
      <Precheck model={model} panel={panel} />
      <DiscoveryTopology packages={packages} connection={snapshot.connection} discovering={graph.discovering}
        inspect={inspect} healthFor={id => summary.instanceHealth.get(id)}
        renderInstance={(id, connected) => (
          <ActrNode id={id} connected={connected} health={graphAssurance.healthFor(id)}
            showDetails={graphAssurance.openDetails(id)} inspect={() => inspect({ kind: 'Instance', id })} />
        )}
      />
      <View style={styles.panel} onLayout={event => { panelY.current = event.nativeEvent.layout.y; }}>
        {visibleDetail && <AssuranceDetails row={visibleDetail} detail={detail} close={closeDetail} query={showEvidence} />}
        <DiscoveryDetails key={JSON.stringify(selected)} selection={selected} snapshot={snapshot}
          summary={summary} error={graph.error} inspect={inspect} />
      </View>
    </>
  );
}

function DiscoveryView(props: DiscoveryProps) {
  const { source, onSelect, bridge } = props;
  const model = useGraph(props);
  const { state, reload, loading, error } = model;
  const panel = useInspection(model);
  const { scroll } = panel;
  return (
    <ScrollView ref={scroll} style={styles.page} contentContainerStyle={styles.content}>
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
        <Text style={styles.message}>{source ? 'Loading App Profile…' : 'Loading open Realm tabs…'}</Text>
      )}
      {error && <Text accessibilityRole="alert" style={styles.message}>{error}</Text>}
      <GraphContentView model={model} panel={panel} bridge={bridge} />
      {state.status === 'ready' && state.content.kind === 'tabs' && (
        <RealmTabList tabs={state.content.tabs} onSelect={onSelect} />
      )}
    </ScrollView>
  );
}

export function ActrDiscoveryPage({
  tabId, bridge = NativeModules.RealmService as Partial<RealmDiscoveryBridge> | undefined,
}: { tabId: string; bridge?: Partial<RealmDiscoveryBridge> }) {
  const [source, setSource] = useState<RealmTab | null>(null);
  return (
    <DiscoveryView key={source ? source.tabId + '/' + source.bindingId : 'list'}
      tabId={tabId} source={source} onSelect={setSource} bridge={bridge} />
  );
}

const styles = StyleSheet.create({
  page: { flex: 1, backgroundColor: '#17191e' },
  content: { paddingHorizontal: 28, paddingVertical: 28, alignItems: 'center' },
  header: { width: '100%', maxWidth: 960, flexDirection: 'row', alignItems: 'flex-start', gap: 16 },
  heading: { flex: 1 },
  title: { color: '#f2f4f8', fontSize: 23, fontWeight: '600' },
  realm: { color: '#b0b9ca', fontSize: 13, marginTop: 5 },
  refresh: { borderWidth: 1, borderColor: '#536176', borderRadius: 6, paddingHorizontal: 13, paddingVertical: 7 },
  disabled: { opacity: 0.5 },
  refreshText: { color: '#dee7f5', fontSize: 13 },
  message: { width: '100%', maxWidth: 960, color: '#b0b9ca', fontSize: 14, marginTop: 24 },
  tabList: { width: '100%', maxWidth: 960, gap: 8, marginTop: 24 },
  listTitle: { color: '#b0b9ca', fontSize: 13, marginBottom: 4 },
  tabRow: { backgroundColor: '#202735', borderColor: '#4e617e', borderWidth: 1, borderRadius: 8, padding: 14 },
  tabTitle: { color: '#f2f4f8', fontSize: 15, fontWeight: '600' },
  applicationHealth: { width: '100%', maxWidth: 960, marginTop: 24, backgroundColor: '#202735', padding: 14, borderRadius: 8, gap: 8 },
  membership: { borderTopWidth: 1, borderTopColor: '#344156', paddingTop: 10, marginTop: 4, gap: 6 },
  findingButton: { alignSelf: 'flex-start', borderColor: '#745258', borderWidth: 1, borderRadius: 6, paddingHorizontal: 9, paddingVertical: 6 },
  nodeHealth: { flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 8, marginTop: 8 },
  badge: { alignSelf: 'flex-start', borderRadius: 4, paddingHorizontal: 8, paddingVertical: 4, fontSize: 12 },
  detailButton: { borderColor: '#536176', borderWidth: 1, borderRadius: 6, paddingHorizontal: 9, paddingVertical: 5 },
  assuranceDetails: { width: '100%', maxWidth: 960, padding: 16, borderRadius: 8, marginTop: 12, backgroundColor: '#202735', gap: 8 },
  evidence: { gap: 5, marginVertical: 6 },
  detailText: { color: '#c7d1e0', fontSize: 13 },
  panel: { width: '100%', maxWidth: 960, gap: 10 },
  node: { padding: 10, borderRadius: 6, borderWidth: 1, borderColor: '#425472', backgroundColor: '#19202d', marginTop: 4 },
  actrId: { color: '#aab5c8', fontSize: 12 },
});
