import React, { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { Pressable, ScrollView, StyleSheet, Text, View } from 'react-native';
import {
  assuranceError, describeFinding, reasonText,
  type AssuranceBridge, type AssuranceEvidence, type AssuranceScope, type Finding, type Health, type NodeHealth,
} from './discovery-assurance';
import { discoveryCopy, type DiscoveryCopy } from './discovery-copy';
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

function headerMeta(props: Props, copy: DiscoveryCopy): { eyebrow: string; heading: string; subtitle?: string } {
  const { selection, snapshot, packages, title } = props;
  if (selection.kind === 'Overview') {
    return {
      eyebrow: copy.ui.applicationDetails,
      heading: title,
      subtitle: applicationIdentitySubtitle(snapshot, title),
    };
  }
  if (selection.kind === 'Links') {
    return { eyebrow: copy.ui.connectionDetails, heading: copy.ui.multipleConnections };
  }
  if (selection.kind === 'Link') {
    const source = packages.find(item => item.reference === selection.source);
    const target = packages.find(item => item.reference === selection.target);
    return {
      eyebrow: copy.ui.connectionDetails,
      heading: `${source ? packageDisplayName(source) : selection.source} → ${target ? packageDisplayName(target) : selection.target}`,
    };
  }
  if (selection.kind === 'Candidate') {
    return { eyebrow: copy.ui.actrDetails, heading: copy.ui.sharedCandidate };
  }
  const item = packages.find(pkg => pkg.reference === selection.reference);
  if (!item) return { eyebrow: copy.ui.actrDetails, heading: selection.reference };
  const baseHeading = packageDisplayName(item);
  return {
    eyebrow: copy.ui.actrDetails,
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

// Signed proof details stay in Raw JSON. The verdict summarizes the guarantees.
const proofDetails = new Set([
  'EGRESS_CLOSED',
  'CONFIDENTIAL_OCI_EGRESS_CLOSED',
  'CONFIDENTIAL_RUNTIME_VERIFIED',
  'CONFIDENTIAL_RUNTIME_SCOPE',
]);

function Verdict({
  health, code, findings, indicatorId = 'detail-status', copy,
}: {
  health: Health;
  code?: string;
  findings?: Finding[];
  indicatorId?: string;
  copy: DiscoveryCopy;
}) {
  const statusInfo = appearance[health.status] ?? appearance.UNKNOWN;
  const statusLabel = copy.statuses[health.status] ?? copy.statuses.UNKNOWN;
  const reasonCode = code ?? health.unavailableCode;
  const reasons = findings?.filter(finding => !proofDetails.has(finding.code)) ?? [];
  const singleReasonFinding = !reasonCode && reasons.length === 1 && !reasons[0].capabilityId
    ? reasonText(reasons[0].code, copy)
    : undefined;
  const summary = reasonCode
    ? reasonText(reasonCode, copy)
    : singleReasonFinding ?? copy.summaries[health.status];
  const visibleFindings = singleReasonFinding ? [] : reasons;
  return (
    <View style={[styles.verdictCard, { borderLeftColor: statusInfo.color }]}>
      <View style={styles.row}>
        <Indicator id={indicatorId} health={health} />
        <Text style={styles.verdictTitle}>{statusLabel}</Text>
      </View>
      {summary && <Text selectable style={styles.text}>{summary}</Text>}
      {visibleFindings.length > 0 && (
        <View style={styles.findingList}>
          {visibleFindings.map((finding, index) => {
            const { description, capabilityId } = describeFinding(finding, copy);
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

function packageLookupIssue(item: DiscoveredPackage) {
  return item.lookup?.errorMessage || (item.lookup?.limitReached ? 'Instance lookup limit reached'
    : item.shared ? 'Shared candidates · membership unconfirmed'
    : !item.instances.length ? (item.lookup ? 'No instances discovered' : 'Instances unchecked') : undefined);
}

function buildRawPayload(props: Props, evidence?: AssuranceEvidence) {
  const { snapshot, title, selection, summary, application, reason, error, packages, row } = props;
  const { app } = snapshot;
  if (selection.kind === 'Overview') {
    const packageIssues = Object.fromEntries(packages.flatMap(item => {
      const issue = packageLookupIssue(item);
      return issue ? [[item.reference, issue]] : [];
    }));
    return {
      application: {
        name: title,
        applicationTemplateId: app?.applicationTemplateId ?? null,
        applicationId: snapshot.realm,
        provider: app?.providerId ?? null,
        profileSequence: app?.profileSequence ?? null,
        verifier: app?.verifierUrl ?? null,
        ...(error ? { discoveryError: error } : {}),
        ...(Object.keys(packageIssues).length ? { packageIssues } : {}),
        summary: {
          status: summary.health.status,
          coveredPackages: summary.coveredPackages,
          totalPackages: summary.totalPackages,
          currentConclusions: summary.currentConclusions,
          totalInstances: summary.totalInstances,
        },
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

function RawJsonSection(props: Props & { copy: DiscoveryCopy }) {
  const { row, scope, reviewId, bridge, selection, copy } = props;
  const [raw, setRaw] = useState(false);
  const [taggedEvidence, setTaggedEvidence] = useState<{ key: string; value: AssuranceEvidence }>();
  const [error, setError] = useState<string>();
  const [loading, setLoading] = useState(false);

  const canQueryEvidence = Boolean(
    (selection.kind === 'Node' || selection.kind === 'Candidate')
      && row?.stateDigestHex && scope && reviewId && bridge?.queryActrAssuranceDetail,
  );
  const evidenceKey = canQueryEvidence ? JSON.stringify([scope, row!.actrId, row!.stateDigestHex]) : '';
  const currentEvidence = canQueryEvidence && taggedEvidence?.key === evidenceKey ? taggedEvidence.value : undefined;

  // New reviews invalidate pending authorizations, not already accepted evidence.
  const activeReview = useRef(reviewId);
  useLayoutEffect(() => {
    activeReview.current = reviewId;
    setLoading(false);
    setError(undefined);
    return () => { activeReview.current = undefined; };
  }, [reviewId]);

  useLayoutEffect(() => {
    setLoading(false);
    setError(undefined);
  }, [evidenceKey]);

  useEffect(() => {
    if (!currentEvidence) return;
    const timer = setTimeout(() => {
      setTaggedEvidence(prev => (prev?.key === evidenceKey ? undefined : prev));
    }, Math.max(0, currentEvidence.expiresAtMs - Date.now()));
    return () => clearTimeout(timer);
  }, [currentEvidence, evidenceKey]);

  const queryEvidence = async () => {
    if (!canQueryEvidence || !row?.stateDigestHex || !scope || !reviewId || !bridge?.queryActrAssuranceDetail) return;
    const requestKey = evidenceKey;
    const requestReview = reviewId;
    setLoading(true);
    setError(undefined);
    try {
      const result = await bridge.queryActrAssuranceDetail({
        ...scope, reviewId: requestReview, actrId: row.actrId, expectedStateDigestHex: row.stateDigestHex,
      });
      if (activeReview.current !== requestReview) return;
      const value = result.evidence;
      if (result.reviewId !== requestReview || value.actrId !== row.actrId
        || value.stateDigestHex !== row.stateDigestHex || value.expiresAtMs <= Date.now()) {
        setError('STATE_CHANGED');
      } else {
        setTaggedEvidence({ key: requestKey, value });
      }
    } catch (failure) {
      if (activeReview.current === requestReview) setError(assuranceError(failure));
    } finally {
      if (activeReview.current === requestReview) setLoading(false);
    }
  };

  const toggleRaw = () => {
    const next = !raw;
    setRaw(next);
    if (next && canQueryEvidence && !currentEvidence && !loading) {
      void queryEvidence();
    }
  };

  return (
    <>
      <Pressable accessibilityRole="button" accessibilityState={{ expanded: raw }} onPress={toggleRaw}>
        <Text style={styles.action}>{raw ? copy.ui.hideJson : copy.ui.rawJson}</Text>
      </Pressable>
      {raw && (
        <>
          {loading && <Text style={styles.mutedNote}>{copy.ui.checkingAccess}</Text>}
          {error && <Text accessibilityRole="alert" style={styles.text}>{reasonText(error, copy)}</Text>}
          <Text selectable style={styles.codeBlock}>
            {JSON.stringify(buildRawPayload(props, currentEvidence), null, 2)}
          </Text>
        </>
      )}
    </>
  );
}

function PrimaryContents(props: Props & { copy: DiscoveryCopy }) {
  const { snapshot, selection, summary, reason, packages, row, inspect, copy } = props;
  const { connection } = snapshot;
  const missingStates: Record<string, string> = copy.missingStates;
  if (selection.kind === 'Overview') {
    const primaryReason = reason && reason !== 'MEMBERS_UNCONFIRMED' ? reason : undefined;
    return <>
      <Verdict health={summary.health} code={summary.currentConclusions === 0 ? primaryReason : undefined} copy={copy} />
      {summary.currentConclusions > 0 && primaryReason && (
        <Field label={copy.ui.verifier} value={reasonText(primaryReason, copy)} />
      )}
    </>;
  }
  if (selection.kind === 'Links') return <>
    <Text style={styles.label}>{copy.ui.chooseConnection}</Text>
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
      <Field label={copy.ui.packages} value={selection.source + ' → ' + selection.target} />
      <Field label={copy.ui.topology} value={source?.active && (source.activeTargets?.has(selection.target) ?? true) ? copy.ui.active : copy.ui.inactive} />
      <Field label={copy.ui.declaredDependencies} value={aliases?.join(', ')} />
      {connected && connection ? <>
        <Field label={copy.ui.authenticatedChannel} value={connection.kind === 'rpc' ? 'RPC' : 'Attach'} />
        <Field label={copy.ui.from} value={connection.frontId} />
        <Field label={copy.ui.to} value={connection.serviceId} />
      </> : <Text style={styles.text}>{copy.ui.unconnectedLink}</Text>}
    </>;
  }
  if (selection.kind === 'Candidate') {
    const shared = summary.shared.find(group => group.ids.includes(selection.id));
    if (!shared) return null;
    return <>
      <Verdict health={summary.instanceHealth.get(selection.id)!} findings={row?.findings} copy={copy} />
      <Field label={copy.ui.possiblePackages} value={shared.references.join(', ')} />
      <Text style={styles.mutedNote}>{copy.ui.unconfirmedCandidate}</Text>
    </>;
  }

  const item = packages.find(p => p.reference === selection.reference);
  if (!item) return null;
  const { instance, missing } = nodeDiscoveryState(props, item);
  const health = instance && summary.instanceHealth.get(instance.id);
  const missingSummary = Object.hasOwn(missingStates, missing) ? missingStates[missing] : missing;
  return <>
    {!instance && !item.instances.length && <Verdict health={{ status: 'UNKNOWN' }} code={missingSummary} copy={copy} />}
    {health && <Verdict health={health} code={health.unavailableCode ??
      (!row && health.status === 'UNKNOWN' && reason !== 'MEMBERS_UNCONFIRMED' ? reason : undefined)}
      findings={row?.findings} copy={copy} />}
    {item.shared?.ids.map(id => (
      <Pressable key={id} accessibilityRole="button" onPress={() => inspect({ kind: 'Candidate', id })}>
        <Text style={styles.action}>{copy.ui.sharedCandidate} · {id}</Text>
      </Pressable>
    ))}
    <Field label={copy.ui.lookup} value={item.lookup?.limitReached ? copy.ui.lookupLimitReached :
      item.instances.length ? item.lookup?.errorMessage : undefined} />
  </>;
}

export function DiscoveryDetails(props: Props) {
  const copy = discoveryCopy();
  const meta = headerMeta(props, copy);
  return (
    <View style={styles.drawer}>
      <View style={styles.header}>
        <View style={styles.headerTop}>
          <Text style={styles.eyebrow}>{meta.eyebrow}</Text>
          <Pressable accessibilityRole="button" onPress={() => props.inspect()}>
            <Text style={styles.closeAction}>{copy.ui.close}</Text>
          </Pressable>
        </View>
        <Text accessibilityRole="header" style={styles.title}>{meta.heading}</Text>
        {meta.subtitle && <Text style={styles.subtitle}>{meta.subtitle}</Text>}
      </View>
      <ScrollView contentContainerStyle={styles.content}>
        <PrimaryContents {...props} copy={copy} />
        {props.selection.kind !== 'Links' && <RawJsonSection {...props} copy={copy} />}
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
