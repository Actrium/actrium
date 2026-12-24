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

function packageName(item: DiscoveredPackage) {
  return parseActrType(item.actrType).name || item.reference;
}

function packageDisplayName(item: DiscoveredPackage) {
  return item.displayName?.trim() || packageName(item);
}

function nodeTitle(item: DiscoveredPackage, id?: string) {
  const name = packageDisplayName(item);
  if (!id && item.shared) return item.displayName?.trim() || item.reference;
  if (item.instances.length > 1 && id) {
    const index = item.instances.findIndex(instance => instance.id === id);
    if (index >= 0) return `${name} · ${index + 1}`;
  }
  return name;
}

function applicationIdentitySubtitle(snapshot: DiscoverySnapshot, title: string): string | undefined {
  const { app, realm } = snapshot;
  const at = realm.indexOf('@');
  const realmId = at >= 0 ? realm.slice(0, at) : realm;
  const realmDomain = at >= 0 ? realm.slice(at + 1) : '';
  const provider = app?.providerId?.trim() || realmDomain;
  const identifier = app?.applicationTemplateId?.trim() || realmId;
  const sequence = app?.profileSequence?.trim();
  const base = provider && identifier ? `${provider}/${identifier}` : (identifier || provider);
  if (!base) return undefined;
  const formatted = sequence ? `${base}@${sequence}` : base;
  return formatted !== title ? formatted : undefined;
}

function headerMeta(props: Props): { eyebrow: string; heading: string; subtitle?: string } {
  const { selection, snapshot, packages, title } = props;
  if (selection.kind === 'Overview') {
    return {
      eyebrow: 'Application details',
      heading: title,
      subtitle: applicationIdentitySubtitle(snapshot, title),
    };
  }
  if (selection.kind === 'Links') {
    return { eyebrow: 'Connection details', heading: 'Multiple connections' };
  }
  if (selection.kind === 'Link') {
    const source = packages.find(item => item.reference === selection.source);
    const target = packages.find(item => item.reference === selection.target);
    return {
      eyebrow: 'Connection details',
      heading: `${source ? packageDisplayName(source) : selection.source} → ${target ? packageDisplayName(target) : selection.target}`,
    };
  }
  if (selection.kind === 'Candidate') {
    return { eyebrow: 'Actr details', heading: 'Shared candidate' };
  }
  const item = packages.find(pkg => pkg.reference === selection.reference);
  if (!item) return { eyebrow: 'Actr details', heading: selection.reference };
  const baseHeading = packageDisplayName(item);
  return {
    eyebrow: 'Actr details',
    heading: nodeTitle(item, selection.id),
    subtitle: item.actrType !== baseHeading ? item.actrType : undefined,
  };
}

function Field({ label, value }: { label: string; value?: string | null }) {
  return value ? (
    <View style={styles.field}>
      <Text style={styles.label}>{label}</Text>
      <Text selectable style={styles.text}>{value}</Text>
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
  const statusInfo = appearance[health.status] ?? appearance.UNKNOWN;
  const reasonCode = code ?? health.unavailableCode;
  const singleReasonFinding = !reasonCode && findings?.length === 1 && !findings[0].capabilityId
    ? (assuranceReasons[findings[0].code] ?? findings[0].code)
    : undefined;
  const summary = reasonCode
    ? (assuranceReasons[reasonCode] ?? reasonCode)
    : singleReasonFinding ?? assuranceSummaries[health.status];
  const visibleFindings = singleReasonFinding ? [] : (findings ?? []);
  return (
    <View style={[styles.verdictCard, { borderLeftColor: statusInfo.color }]}>
      <View style={styles.row}>
        <Indicator id={indicatorId} health={health} />
        <Text style={styles.verdictTitle}>{statusInfo.label}</Text>
      </View>
      {summary && <Text selectable style={styles.text}>{summary}</Text>}
      {visibleFindings.length > 0 && (
        <View style={styles.findingList}>
          {visibleFindings.map((finding, index) => {
            const { description, capabilityId } = describeFinding(finding);
            return (
              <View key={index} style={styles.findingItem}>
                <Text selectable style={styles.text}>
                  {visibleFindings.length > 1 || summary ? '• ' : ''}{description}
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
  row, scope, reviewId, bridge, evidenceKey, onEvidenceChange,
}: Pick<Props, 'row' | 'scope' | 'reviewId' | 'bridge'> & {
  evidenceKey: string;
  onEvidenceChange(key: string, value?: AssuranceEvidence): void;
}) {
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
  useEffect(() => () => onEvidenceChange(evidenceKey, undefined), [evidenceKey, onEvidenceChange]);
  useEffect(() => {
    if (!evidence) return;
    const timer = setTimeout(() => {
      setEvidence(undefined);
      onEvidenceChange(evidenceKey, undefined);
    }, Math.max(0, evidence.expiresAtMs - Date.now()));
    return () => clearTimeout(timer);
  }, [evidence, evidenceKey, onEvidenceChange]);
  if (!row?.stateDigestHex || !scope || !reviewId || !bridge?.queryActrAssuranceDetail) return null;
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
      } else {
        setEvidence(value);
        onEvidenceChange(evidenceKey, value);
      }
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

function nodeDiscoveryState(props: Props, item: DiscoveredPackage) {
  const instance = item.instances.find(i => i.id === (props.selection.kind === 'Node' ? props.selection.id : undefined));
  const source = instance?.connected ? 'Authenticated endpoint'
    : item.lookup?.managedBinding ? 'Managed deployment binding' : 'Discovered by type';
  const missing = item.shared ? 'Shared candidates · membership unconfirmed'
    : props.discovering ? 'Discovering instances…'
    : item.lookup?.errorMessage || (item.lookup?.managedBinding ? 'No current managed binding'
      : item.lookup ? 'No instances discovered' : 'Instances unchecked');
  return { instance, source, missing };
}

function buildRawPayload(props: Props, evidence?: AssuranceEvidence) {
  const { snapshot, title, selection, summary, application, reason, packages, row } = props;
  const { app } = snapshot;
  if (selection.kind === 'Overview') {
    return {
      application: {
        name: title,
        applicationTemplateId: app?.applicationTemplateId ?? null,
        applicationId: snapshot.realm,
        provider: app?.providerId ?? null,
        profileSequence: app?.profileSequence ?? null,
        verifier: app?.verifierUrl ?? null,
        verifierApplicationAssurance: {
          status: application.status,
          unavailableCode: reason ?? application.unavailableCode ?? null,
          validUntilMs: application.validUntilMs ?? null,
        },
      },
      snapshot,
    };
  }
  if (selection.kind === 'Candidate') {
    const shared = summary.shared.find(group => group.ids.includes(selection.id));
    return {
      actr: {
        actrId: selection.id,
        possiblePackages: shared?.references ?? [],
        assurance: row ?? null,
        ...(evidence ? { evidence } : {}),
      },
      snapshot,
    };
  }
  if (selection.kind === 'Node') {
    const item = packages.find(p => p.reference === selection.reference);
    if (!item) return snapshot;
    const { instance, source, missing } = nodeDiscoveryState(props, item);
    return {
      actr: {
        displayName: item.displayName ?? null,
        package: item.reference,
        version: item.actrType.split('@')[1] ?? null,
        role: item.role ?? 'Service',
        actrType: item.actrType,
        actrId: instance?.id ?? null,
        topology: item.active ? 'Active' : 'Inactive',
        discovery: instance ? source : item.instances.length ? null : missing,
        declaredDependencies: item.dependencies.map(dep => `${dep.alias} → ${dep.targetPackage}`),
        validUntil: row?.validUntilMs ? new Date(row.validUntilMs).toLocaleString() : null,
        assurance: row ?? null,
        ...(evidence ? { evidence } : {}),
      },
      snapshot,
    };
  }
  return snapshot;
}

function PrimaryContents(props: Props) {
  const { snapshot, selection, summary, reason, packages, row, inspect } = props;
  const { connection } = snapshot;
  if (selection.kind === 'Overview') {
    const primaryReason = reason && reason !== 'MEMBERS_UNCONFIRMED' ? reason : undefined;
    return <>
      <Verdict health={summary.health} code={summary.currentConclusions === 0 ? primaryReason : undefined} />
      {summary.currentConclusions > 0 && primaryReason && (
        <Field label="Verifier" value={assuranceReasons[primaryReason] ?? primaryReason} />
      )}
      <Text style={styles.text}>
        {summary.coveredPackages}/{summary.totalPackages} packages covered · {summary.currentConclusions}/{summary.totalInstances} instances with signed conclusions
      </Text>
      {packages.map(item => {
        const issue = item.lookup?.errorMessage || (item.lookup?.limitReached ? 'Instance lookup limit reached'
          : item.shared ? 'Shared candidates · membership unconfirmed'
          : !item.instances.length ? (item.lookup ? 'No instances discovered' : 'Instances unchecked') : undefined);
        return issue && <Pressable key={item.reference} accessibilityRole="button"
          onPress={() => inspect({ kind: 'Node', reference: item.reference })}>
          <Text style={styles.action}>{item.reference} · {issue}</Text>
        </Pressable>;
      })}
      <Field label="Discovery" value={props.error} />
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
    return <>
      <Field label="Packages" value={selection.source + ' → ' + selection.target} />
      <Field label="Topology" value={source?.active && (source.activeTargets?.has(selection.target) ?? true) ? 'Active' : 'Inactive'} />
      <Field label="Declared dependencies" value={aliases?.join(', ')} />
      {connected && connection ? <>
        <Field label="Authenticated channel" value={connection.kind === 'rpc' ? 'RPC' : 'Attach'} />
        <Field label="From" value={connection.frontId} />
        <Field label="To" value={connection.serviceId} />
      </> : <Text style={styles.text}>Declared by the Application Profile. No live connection has been confirmed.</Text>}
    </>;
  }
  if (selection.kind === 'Candidate') {
    const shared = summary.shared.find(group => group.ids.includes(selection.id));
    if (!shared) return null;
    return <>
      <Verdict health={summary.instanceHealth.get(selection.id)!} findings={row?.findings} />
      <Field label="Possible packages" value={shared.references.join(', ')} />
      <Text style={styles.mutedNote}>The package reference for this candidate is unconfirmed.</Text>
    </>;
  }

  const item = packages.find(p => p.reference === selection.reference);
  if (!item) return null;
  const { instance, missing } = nodeDiscoveryState(props, item);
  const health = instance && summary.instanceHealth.get(instance.id);
  return <>
    {!instance && !item.instances.length && <Verdict health={{ status: 'UNKNOWN' }} code={missing} />}
    {health && <Verdict health={health} code={health.unavailableCode ??
      (!row && health.status === 'UNKNOWN' && reason !== 'MEMBERS_UNCONFIRMED' ? reason : undefined)}
      findings={row?.findings} />}
    {item.shared?.ids.map(id => (
      <Pressable key={id} accessibilityRole="button" onPress={() => inspect({ kind: 'Candidate', id })}>
        <Text style={styles.action}>Shared candidate · {id}</Text>
      </Pressable>
    ))}
    <Field label="Lookup" value={item.lookup?.limitReached ? 'Instance lookup limit reached' :
      item.instances.length ? item.lookup?.errorMessage : undefined} />
  </>;
}

export function DiscoveryDetails(props: Props) {
  const [raw, setRaw] = useState(false);
  const [taggedEvidence, setTaggedEvidence] = useState<{ key: string; value: AssuranceEvidence }>();
  const meta = headerMeta(props);
  const showEvidence = Boolean((props.selection.kind === 'Node' || props.selection.kind === 'Candidate') && props.row);
  const evidenceKey = showEvidence ? JSON.stringify([props.scope, props.row!.actrId, props.row!.stateDigestHex]) : '';
  const handleEvidenceChange = React.useCallback((key: string, value?: AssuranceEvidence) => {
    setTaggedEvidence(prev => {
      if (value) return { key, value };
      return prev?.key === key ? undefined : prev;
    });
  }, []);
  const currentEvidence = showEvidence && taggedEvidence?.key === evidenceKey ? taggedEvidence.value : undefined;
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
        {showEvidence && (
          <Evidence
            key={evidenceKey}
            evidenceKey={evidenceKey}
            onEvidenceChange={handleEvidenceChange}
            {...props}
          />
        )}
        {props.selection.kind !== 'Links' && (
          <>
            <Pressable accessibilityRole="button" accessibilityState={{ expanded: raw }} onPress={() => setRaw(!raw)}>
              <Text style={styles.action}>{raw ? 'Hide JSON' : 'Raw JSON'}</Text>
            </Pressable>
            {raw && (
              <Text selectable style={styles.codeBlock}>
                {JSON.stringify(buildRawPayload(props, currentEvidence), null, 2)}
              </Text>
            )}
          </>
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
  codeBlock: { fontSize: 12, lineHeight: 18, color: '#c8d4e6', backgroundColor: '#151c27', padding: 10, borderRadius: 6 },
});
