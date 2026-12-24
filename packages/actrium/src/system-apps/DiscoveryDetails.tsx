import React, { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { Pressable, ScrollView, StyleSheet, Text, View } from 'react-native';
import {
  assuranceError, assuranceReasons, assuranceSummaries, describeCapability, describeFinding,
  type AssuranceBridge, type AssuranceEvidence, type AssuranceScope, type Finding, type Health, type NodeHealth,
} from './discovery-assurance';
import type { DiscoveredPackage, DiscoverySnapshot, Inspection, Summary } from './discovery-graph';
import { appearance, Indicator } from './DiscoveryTopology';

type Props = {
  selection: Inspection;
  snapshot: DiscoverySnapshot;
  packages: DiscoveredPackage[];
  summary: Summary;
  title: string;
  application: Health;
  reason?: string;
  error?: string;
  discovering: boolean;
  row?: NodeHealth;
  scope?: AssuranceScope;
  reviewId?: string;
  bridge?: Partial<AssuranceBridge>;
  inspect(value?: Inspection): void;
};

function parseActrType(actrType: string) {
  const [identity, version] = actrType.split('@');
  const slash = identity.indexOf('/');
  return {
    name: slash >= 0 ? identity.slice(slash + 1) : identity,
    version,
  };
}

function roleLabel(role?: DiscoveredPackage['role']) {
  if (role === 'Front Actr') return 'App interface (this tab)';
  if (role === 'Primary Service') return 'Main backend service';
  return 'Supporting service';
}

function packageName(item: DiscoveredPackage) {
  return parseActrType(item.actrType).name || item.reference;
}

function nodeTitle(item: DiscoveredPackage, id?: string) {
  const name = packageName(item);
  if (!id && item.shared) return item.reference;
  if (item.instances.length > 1 && id) {
    const index = item.instances.findIndex(instance => instance.id === id);
    if (index >= 0) return `${name} · ${index + 1}`;
  }
  return name;
}

function headerMeta(props: Props): { eyebrow: string; heading: string; subtitle?: string } {
  const { selection, packages, title } = props;
  if (selection.kind === 'Overview') {
    return { eyebrow: 'Application details', heading: title };
  }
  if (selection.kind === 'Links') {
    return { eyebrow: 'Connection details', heading: 'Multiple connections' };
  }
  if (selection.kind === 'Link') {
    const source = packages.find(item => item.reference === selection.source);
    const target = packages.find(item => item.reference === selection.target);
    return {
      eyebrow: 'Connection details',
      heading: `${source ? packageName(source) : selection.source} → ${target ? packageName(target) : selection.target}`,
    };
  }
  if (selection.kind === 'Candidate') {
    return { eyebrow: 'Actr details', heading: 'Unconfirmed instance', subtitle: 'Shared service type' };
  }
  const item = packages.find(pkg => pkg.reference === selection.reference);
  if (!item) return { eyebrow: 'Actr details', heading: selection.reference };
  const { version } = parseActrType(item.actrType);
  return {
    eyebrow: 'Actr details',
    heading: nodeTitle(item, selection.id),
    subtitle: [roleLabel(item.role), version && `v${version}`].filter(Boolean).join(' · '),
  };
}

function Field({ label, value, hint }: { label: string; value?: string | null; hint?: string }) {
  return value ? (
    <View style={styles.field}>
      <Text style={styles.label}>{label}</Text>
      <Text selectable style={styles.text}>{value}</Text>
      {hint && <Text style={styles.mutedNote}>{hint}</Text>}
    </View>
  ) : null;
}

function Verdict({
  health, code, findings, indicatorId = 'detail-status',
}: {
  health: Health;
  code?: string;
  findings?: Finding[];
  indicatorId?: string;
}) {
  const tone = appearance[health.status] ?? appearance.UNKNOWN;
  const reason = code ?? health.unavailableCode;
  const summary = reason
    ? (assuranceReasons[reason] ?? reason)
    : (!findings?.length || health.status === 'UNCONTROLLED')
      ? assuranceSummaries[health.status]
      : undefined;
  return (
    <View style={[styles.verdictCard, { borderLeftColor: tone.color }]}>
      <View style={styles.row}>
        <Indicator id={indicatorId} health={health} />
        <Text style={styles.verdictTitle}>{tone.label}</Text>
      </View>
      {summary && <Text selectable style={styles.text}>{summary}</Text>}
      {findings && findings.length > 0 && (
        <View style={styles.findingList}>
          {findings.map((finding, index) => {
            const { description, capabilityId } = describeFinding(finding);
            return (
              <View key={index} style={styles.findingItem}>
                <Text selectable style={styles.text}>
                  {findings.length > 1 || summary ? '• ' : ''}{description}
                </Text>
                {capabilityId && <Text selectable style={styles.codeTag}>{capabilityId}</Text>}
              </View>
            );
          })}
        </View>
      )}
    </View>
  );
}

function Evidence({
  row, scope, reviewId, bridge, visible,
}: Pick<Props, 'row' | 'scope' | 'reviewId' | 'bridge'> & { visible: boolean }) {
  const [evidence, setEvidence] = useState<AssuranceEvidence>();
  const [error, setError] = useState<string>();
  const [loading, setLoading] = useState(false);
  // New reviews invalidate pending authorizations, not already accepted evidence.
  // Scope, ActrId and state digest are part of the component key below.
  const activeReview = useRef(reviewId);
  useLayoutEffect(() => {
    activeReview.current = reviewId;
    setLoading(false);
    setError(undefined);
    return () => { activeReview.current = undefined; };
  }, [reviewId]);
  useEffect(() => {
    if (!evidence) return;
    const timer = setTimeout(() => setEvidence(undefined), Math.max(0, evidence.expiresAtMs - Date.now()));
    return () => clearTimeout(timer);
  }, [evidence]);
  if (!visible || !row?.stateDigestHex || !scope || !reviewId || !bridge?.queryActrAssuranceDetail) return null;
  const query = async () => {
    if (!row.stateDigestHex || !bridge.queryActrAssuranceDetail) return;
    setLoading(true);
    setError(undefined);
    try {
      const result = await bridge.queryActrAssuranceDetail({
        ...scope, reviewId, actrId: row.actrId, expectedStateDigestHex: row.stateDigestHex,
      });
      if (activeReview.current !== reviewId) return;
      const value = result.evidence;
      if (result.reviewId !== reviewId || value.actrId !== row.actrId
        || value.stateDigestHex !== row.stateDigestHex || value.expiresAtMs <= Date.now()) {
        setError('STATE_CHANGED');
      } else setEvidence(value);
    } catch (failure) {
      if (activeReview.current === reviewId) setError(assuranceError(failure));
    } finally {
      if (activeReview.current === reviewId) setLoading(false);
    }
  };
  return evidence ? <>
    <Field label="Runtime" value={[evidence.workloadProfile, evidence.workloadVersion].filter(Boolean).join(' · ')} />
    <Field label="Requested permissions" value={evidence.requestedCapabilities.map(capability =>
      describeCapability(capability.id, capability.optional)).join('\n')} />
    <Field label="Components" value={evidence.components.join(', ')} />
    <Field label="State digest" value={evidence.stateDigestHex} />
    <Field label="Verifier" value={evidence.verifierUrl} />
    <Field label="Evidence valid until" value={new Date(evidence.expiresAtMs).toLocaleString()} />
  </> : <>
    {error && <Text accessibilityRole="alert" style={styles.text}>{assuranceReasons[error] ?? error}</Text>}
    <Pressable accessibilityRole="button" disabled={loading} onPress={query}>
      <Text style={styles.action}>{loading ? 'Checking access…' : 'Show evidence'}</Text>
    </Pressable>
  </>;
}

function PrimaryContents(props: Props) {
  const { snapshot, selection, summary, reason, packages, row, inspect } = props;
  const { connection } = snapshot;
  if (selection.kind === 'Overview') {
    const primaryReason = reason && reason !== 'MEMBERS_UNCONFIRMED' ? reason : undefined;
    return <>
      <Text style={styles.label}>Current application privacy summary</Text>
      <Verdict health={summary.health} code={summary.currentConclusions === 0 ? primaryReason : undefined} />
      {summary.currentConclusions > 0 && primaryReason && (
        <Field label="Verification notice" value={assuranceReasons[primaryReason] ?? primaryReason} />
      )}
      <Text style={styles.text}>
        {summary.coveredPackages} of {summary.totalPackages} active components verified · {summary.currentConclusions} of {summary.totalInstances} running instances checked
      </Text>
      {packages.map(item => {
        const issue = item.lookup?.errorMessage || (item.lookup?.limitReached ? 'Instance lookup limit reached'
          : item.shared ? 'Multiple matching instances · assignment unconfirmed'
          : !item.instances.length ? (item.lookup ? 'No running instances found' : 'Not checked yet') : undefined);
        return issue && <Pressable key={item.reference} accessibilityRole="button"
          onPress={() => inspect({ kind: 'Node', reference: item.reference })}>
          <Text style={styles.action}>{packageName(item)} · {issue}</Text>
        </Pressable>;
      })}
      <Field label="Discovery notice" value={props.error} />
    </>;
  }
  if (selection.kind === 'Links') return <>
    <Text style={styles.label}>Choose a connection</Text>
    {selection.links.map(link => (
      <Pressable key={JSON.stringify(link)} accessibilityRole="button" onPress={() => inspect(link)}>
        <Text style={styles.action}>{link.source} → {link.target}</Text>
      </Pressable>
    ))}
  </>;
  if (selection.kind === 'Link') {
    const source = packages.find(item => item.reference === selection.source);
    const aliases = source?.dependencies.filter(dep => dep.targetPackage === selection.target).map(dep => dep.alias);
    const connected = selection.source === snapshot.frontPackage && selection.target === snapshot.primaryPackage;
    const active = source?.active && (source.activeTargets?.has(selection.target) ?? true);
    return <>
      <Field label="Status in this tab" value={active ? 'In use by this tab' : 'Not currently used by this tab'} />
      <Field label="Connection" value={connected && connection
        ? (connection.kind === 'rpc' ? 'Encrypted & authenticated RPC channel' : 'Encrypted & authenticated session (Attach)')
        : 'Declared in the app configuration; no live connection is currently confirmed.'} />
      <Field label="Dependency role" value={aliases?.join(', ')} />
    </>;
  }
  if (selection.kind === 'Candidate') {
    const shared = summary.shared.find(group => group.ids.includes(selection.id));
    if (!shared) return null;
    return <>
      <Verdict health={summary.instanceHealth.get(selection.id)!} findings={row?.findings} />
      <Text style={styles.mutedNote}>
        Multiple components in this app share the same service type, so this running instance cannot be assigned to a single component.
      </Text>
      <Field label="Possible components" value={shared.references.join(', ')} />
    </>;
  }

  const item = packages.find(p => p.reference === selection.reference);
  if (!item) return null;
  const instance = item.instances.find(i => i.id === selection.id);
  const health = instance && summary.instanceHealth.get(instance.id);
  const missing = item.shared ? 'Multiple matching instances · assignment unconfirmed'
    : props.discovering ? 'Checking running instances…'
    : item.lookup?.errorMessage || (item.lookup?.managedBinding ? 'No active deployment binding'
      : item.lookup ? 'No running instances found' : 'Not checked yet');
  return <>
    {!instance && !item.instances.length && <Verdict health={{ status: 'UNKNOWN' }} code={missing} />}
    {health && <Verdict health={health} code={health.unavailableCode ??
      (!row && health.status === 'UNKNOWN' && reason !== 'MEMBERS_UNCONFIRMED' ? reason : undefined)}
      findings={row?.findings} />}
    {item.shared?.ids.map(id => (
      <Pressable key={id} accessibilityRole="button" onPress={() => inspect({ kind: 'Candidate', id })}>
        <Text style={styles.action}>Unconfirmed instance · {id}</Text>
      </Pressable>
    ))}
    <Field label="Discovery notice" value={item.lookup?.limitReached ? 'Instance lookup limit reached' :
      item.instances.length ? item.lookup?.errorMessage : undefined} />
  </>;
}

function TechnicalContents(props: Props) {
  const { snapshot, selection, packages, application, reason, row } = props;
  const { app, connection } = snapshot;
  if (selection.kind === 'Overview') {
    return <>
      <Field label="Application ID" value={snapshot.realm} />
      <Field label="Provider" value={app?.providerId} />
      <Field label="Profile sequence" value={app?.profileSequence} />
      <Field label="Verifier" value={app?.verifierUrl} />
      <Text style={styles.label}>Remote application check</Text>
      <Verdict indicatorId="verifier-detail-status" health={application} code={reason} />
    </>;
  }
  if (selection.kind === 'Links') return null;
  if (selection.kind === 'Link') {
    const connected = selection.source === snapshot.frontPackage && selection.target === snapshot.primaryPackage;
    return <>
      <Field label="Package references" value={selection.source + ' → ' + selection.target} />
      {connected && connection && <>
        <Field label="Authenticated channel" value={connection.kind === 'rpc' ? 'RPC' : 'Attach'} />
        <Field label="From" value={connection.frontId} />
        <Field label="To" value={connection.serviceId} />
      </>}
    </>;
  }
  if (selection.kind === 'Candidate') {
    return <Field label="ActrId" value={selection.id} />;
  }
  const item = packages.find(p => p.reference === selection.reference);
  if (!item) return null;
  const instance = item.instances.find(i => i.id === selection.id);
  const source = instance?.connected ? 'Directly connected & authenticated'
    : item.lookup?.managedBinding ? 'Linked by deployment platform (not directly connected)'
    : 'Matched by service type (binding unconfirmed)';
  const missing = item.shared ? 'Multiple matching instances · assignment unconfirmed'
    : props.discovering ? 'Checking running instances…'
    : item.lookup?.errorMessage || (item.lookup?.managedBinding ? 'No active deployment binding'
      : item.lookup ? 'No running instances found' : 'Not checked yet');
  const dependencies = item.dependencies.map(dep => {
    const target = packages.find(p => p.reference === dep.targetPackage);
    const targetLabel = target ? packageName(target) : dep.targetPackage;
    return dep.alias === targetLabel ? targetLabel : `${dep.alias} → ${targetLabel}`;
  }).join('\n');
  return <>
    <Field
      label="Status in this tab"
      value={item.active ? 'In use by this tab' : 'Not currently used by this tab'}
      hint={!item.active ? 'Declared by this app, but inactive in the current tab.' : undefined}
    />
    <Field label="Connection" value={instance ? source : item.instances.length ? undefined : missing} />
    <Field label="Calls services" value={dependencies} />
    <Field label="Package alias" value={item.reference} />
    <Field label="Actr type" value={item.actrType} />
    <Field label="ActrId" value={instance?.id} />
    <Field label="Verification valid until" value={row?.validUntilMs ? new Date(row.validUntilMs).toLocaleString() : undefined} />
  </>;
}

export function DiscoveryDetails(props: Props) {
  const [technical, setTechnical] = useState(false);
  const [raw, setRaw] = useState(false);
  const meta = headerMeta(props);
  const showEvidence = (props.selection.kind === 'Node' || props.selection.kind === 'Candidate') && props.row;
  return (
    <View style={styles.drawer}>
      <View style={styles.header}>
        <View style={styles.headerTop}>
          <Text style={styles.eyebrow}>{meta.eyebrow}</Text>
          <Pressable accessibilityRole="button" onPress={() => props.inspect()}>
            <Text style={styles.closeAction}>Close</Text>
          </Pressable>
        </View>
        <Text accessibilityRole="header" style={styles.title}>{meta.heading}</Text>
        {meta.subtitle && <Text style={styles.subtitle}>{meta.subtitle}</Text>}
      </View>
      <ScrollView contentContainerStyle={styles.content}>
        <PrimaryContents {...props} />
        {props.selection.kind !== 'Links' && (
          <View style={styles.technicalSection}>
            <Pressable
              accessibilityRole="button"
              accessibilityState={{ expanded: technical }}
              onPress={() => setTechnical(!technical)}
              style={styles.disclosure}
            >
              <Text style={styles.disclosureLabel}>More info</Text>
              <Text style={styles.disclosureToggle}>{technical ? 'Hide' : 'Show'}</Text>
            </Pressable>
            <View style={technical ? styles.technicalBody : undefined}>
              {technical && <TechnicalContents {...props} />}
              {showEvidence && (
                <Evidence
                  key={JSON.stringify([props.scope, props.row!.actrId, props.row!.stateDigestHex])}
                  visible={technical}
                  {...props}
                />
              )}
              {technical && (
                <>
                  <Pressable accessibilityRole="button" accessibilityState={{ expanded: raw }} onPress={() => setRaw(!raw)}>
                    <Text style={styles.action}>{raw ? 'Hide JSON' : 'Raw JSON'}</Text>
                  </Pressable>
                  {raw && <Text selectable style={styles.codeBlock}>{JSON.stringify(props.snapshot, null, 2)}</Text>}
                </>
              )}
            </View>
          </View>
        )}
      </ScrollView>
    </View>
  );
}

const styles = StyleSheet.create({
  drawer: { width: 350, maxWidth: '100%', backgroundColor: '#1c2432', borderLeftWidth: 1, borderColor: '#344156' },
  header: { paddingHorizontal: 18, paddingTop: 16, paddingBottom: 14, gap: 4, borderBottomWidth: 1, borderBottomColor: '#2a3547' },
  headerTop: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' },
  eyebrow: { fontSize: 12, fontWeight: '600', color: '#97a7bf' },
  closeAction: { fontSize: 14, color: '#a8ccff', paddingVertical: 2 },
  title: { fontSize: 18, fontWeight: '600', color: '#f5f7fb' },
  subtitle: { fontSize: 13, color: '#9fb0c7' },
  content: { padding: 18, gap: 16 },
  verdictCard: {
    backgroundColor: '#232d3f',
    borderWidth: 1,
    borderColor: '#34435a',
    borderLeftWidth: 3,
    borderRadius: 8,
    padding: 13,
    gap: 8,
  },
  verdictTitle: { fontSize: 15, fontWeight: '600', color: '#f5f7fb' },
  findingList: { gap: 8, paddingTop: 2 },
  findingItem: { gap: 4 },
  codeTag: {
    fontSize: 12,
    color: '#a9bad2',
    backgroundColor: '#171f2c',
    paddingHorizontal: 7,
    paddingVertical: 2,
    borderRadius: 4,
    alignSelf: 'flex-start',
  },
  field: { gap: 4 },
  row: { flexDirection: 'row', alignItems: 'center', gap: 8 },
  label: { fontSize: 12, color: '#a1b0c6', fontWeight: '600' },
  text: { fontSize: 14, lineHeight: 20, color: '#e0e7ef', flexShrink: 1 },
  mutedNote: { fontSize: 12, lineHeight: 18, color: '#95a5bd' },
  action: { fontSize: 14, color: '#a8ccff', paddingVertical: 6 },
  technicalSection: { borderTopWidth: 1, borderTopColor: '#2c384c', paddingTop: 12, marginTop: 4, gap: 12 },
  disclosure: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingVertical: 4 },
  disclosureLabel: { fontSize: 13, fontWeight: '600', color: '#b4c3d8' },
  disclosureToggle: { fontSize: 13, color: '#a8ccff' },
  technicalBody: { gap: 14, paddingTop: 2 },
  codeBlock: { fontSize: 12, lineHeight: 18, color: '#c8d4e6', backgroundColor: '#151c27', padding: 10, borderRadius: 6 },
});
