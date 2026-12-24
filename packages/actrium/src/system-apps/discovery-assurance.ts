import { useEffect, useState } from 'react';

export type AssuranceScope = {
  tabId: string;
  sourceTabId: string;
  sourceBindingId: string;
  discoveryId: string;
};

export const assuranceStatuses = ['CONTROLLED', 'PRECHECK_CONTROLLED', 'UNKNOWN', 'UNCONTROLLED'] as const;
export type AssuranceStatus = typeof assuranceStatuses[number];
export type Finding = {
  code: string;
  result: AssuranceStatus;
  capabilityId?: string;
};
export type Health = { status: AssuranceStatus; unavailableCode?: string; validUntilMs?: number | null };
export type NodeHealth = Health & { actrId: string; stateDigestHex?: string | null; findings: Finding[] };
export type AssuranceReview = {
  source: AssuranceScope;
  reviewId: string;
  application: Health | null;
  rows: NodeHealth[];
};

export type AssuranceEvidence = {
  actrId: string;
  stateDigestHex: string;
  verifierUrl: string;
  expiresAtMs: number;
  workloadProfile: string;
  workloadVersion?: string;
  findings: Finding[];
  requestedCapabilities: { id: string; optional: boolean }[];
  components: string[];
};

export type AssuranceBridge = {
  getApplicationAssurance(input: AssuranceScope): Promise<AssuranceReview>;
  queryActrAssuranceDetail(input: AssuranceScope & {
    reviewId: string; actrId: string; expectedStateDigestHex: string;
  }): Promise<{ reviewId: string; evidence: AssuranceEvidence }>;
};

export const assuranceSummaries: Record<AssuranceStatus, string> = {
  CONTROLLED: 'Verified: data stays within encrypted app boundaries and is not retained after use.',
  PRECHECK_CONTROLLED: 'Declared permissions passed precheck; host runtime was not independently verified.',
  UNKNOWN: 'Privacy guarantees could not be fully verified yet.',
  UNCONTROLLED: 'Can access external networks or store data outside verified boundaries.',
};

export const assuranceReasons: Record<string, string> = {
  NATIVE_RUNTIME: 'Runs as native code outside a verifiable sandbox.',
  CONFIDENTIAL_RUNTIME_VERIFIED: 'Current confidential runtime admission verified.',
  CONFIDENTIAL_RUNTIME_SCOPE: 'Deployment and GPU lease commitment',
  UNKNOWN_PROFILE: 'Uses an unrecognized runtime profile.',
  UNKNOWN_HOST_CAPABILITY_CATALOG: 'Host permission catalog could not be verified.',
  UNKNOWN_HOST_COMPONENT: 'Uses an interface component not recognized by the verifier.',
  UNIMPLEMENTED_HOST_CAPABILITY: 'Requests an unsupported host permission',
  POSSIBLE_EGRESS: 'Can send or store data outside verified app boundaries',
  UI_OUTPUT: 'Displays user interface on your screen.',
  UNCLASSIFIED_CAPABILITY: 'Requests a permission with unknown privacy impact',
  UNVERIFIED_PACKAGE_ARTIFACT: 'Signed package archive was not available to the verifier.',
  UNVERIFIED_HOST_EVIDENCE: 'Declared permissions passed precheck; host runtime was not independently verified.',
  EVIDENCE_UNAVAILABLE: 'This component has not reported its verification status yet.',
  EVIDENCE_INVALID: 'Runtime verification report could not be validated.',
  ASSURANCE_PENDING: 'Verification in progress…',
  ASSURANCE_EXPIRED: 'Verification check expired. Refresh to check again.',
  ASSURANCE_INVALID: 'Verification signature could not be validated.',
  ASSURANCE_QUERY_LIMIT: 'Too many instances to verify in a single check.',
  PACKAGE_UNCONFIRMED: 'Could not confirm that this instance runs the declared package.',
  MEMBERS_UNCONFIRMED: 'Application membership is not confirmed remotely; status above is summarized from verified components.',
  MEMBER_ASSURANCE_UNAVAILABLE: 'One or more components lack a current verification check.',
  VERIFIER_NOT_CONFIGURED: 'No verifier is configured to check permissions for this application.',
  VERIFIER_UNAVAILABLE: 'Verification service is currently unavailable.',
  VERIFIER_TRUST_INVALID: 'Verification service configuration or connection could not be trusted.',
  POLICY_UNSUPPORTED: 'Application verification policy changed or is unavailable.',
  STATE_CHANGED: 'Component state changed. Refresh the graph.',
  discovery_service_changed: 'The service connection changed. Refresh the graph.',
  PERMISSION_DENIED: 'You do not have permission to view detailed runtime evidence.',
  UNAUTHENTICATED: 'This tab could not be authenticated with the verifier.',
};

const egressCapabilityDescriptions: Record<string, string> = {
  'net.https': 'Can connect to external websites or APIs over HTTPS',
  'net.http': 'Can make unencrypted HTTP requests to external networks',
  'fs.data.read-write': 'Can save persistent files to storage',
  'wasi.data.read-write': 'Can save persistent files to storage',
  'host:local-storage.setItem': 'Can store data locally on this device',
  'host:local-storage.replaceItems': 'Can store or replace local data on this device',
  'host:clipboard.write': 'Can copy content to your system clipboard',
  'host:file-export.save': 'Can export or save files to your device',
  'host:file-import.openPreview': 'Can open imported files in an external preview',
  'host:speech.recognize': 'Can send audio to speech recognition services',
  'host:tts.speak': 'Can send text to speech synthesis services',
  'host:tab.setTitle': 'Can update the tab title',
  'host:oci.guest-log': 'Can write container logs on the host',
  'host:wasm.guest-log': 'Can write runtime logs on the host',
  'host:wasm.legacy-rpc': 'Can send legacy RPC calls without scoped boundary checks',
  'actr.stream.send': 'Can send data streams outside scoped RPC checks',
};

const internalCapabilityDescriptions: Record<string, string> = {
  'actr.call': 'Call connected app services',
  'actr.receive': 'Receive requests from connected components',
  'actr.stream.receive': 'Receive incoming data streams',
  'host:wasm.data-stream': 'Stream data between app components',
  'fs.data.read-only': 'Read bundled or read-only data',
  'wasi.data.read-only': 'Read bundled or read-only data',
  'service.call': 'Communicate with the main app service',
  'service.on': 'Receive updates from the main app service',
  'host:tab.setActiveTopology': 'Report active service usage for this tab',
};

export function describeFinding({ code, capabilityId }: Finding): { description: string; capabilityId?: string } {
  if (code === 'POSSIBLE_EGRESS' && capabilityId) {
    if (Object.hasOwn(egressCapabilityDescriptions, capabilityId)) {
      return { description: egressCapabilityDescriptions[capabilityId], capabilityId };
    }
    if (capabilityId.startsWith('net:https://')) {
      return { description: egressCapabilityDescriptions['net.https'], capabilityId };
    }
  }
  return { description: assuranceReasons[code] ?? code, capabilityId };
}

export function describeCapability(id: string, optional?: boolean): string {
  const suffix = optional ? ' (optional)' : '';
  const description = egressCapabilityDescriptions[id] ?? internalCapabilityDescriptions[id];
  return description ? `${description} (${id})${suffix}` : `${id}${suffix}`;
}

export function sameScope(a: AssuranceScope, b: AssuranceScope): boolean {
  return a.tabId.toLowerCase() === b.tabId.toLowerCase()
    && a.sourceTabId.toLowerCase() === b.sourceTabId.toLowerCase()
    && a.sourceBindingId.toLowerCase() === b.sourceBindingId.toLowerCase()
    && a.discoveryId.toLowerCase() === b.discoveryId.toLowerCase();
}

export function effectiveHealth<T extends Health>(health: T | null | undefined, now: number): T | Health {
  if (!health) return { status: 'UNKNOWN' };
  if (typeof health.validUntilMs === 'number' && health.validUntilMs <= now) {
    return { status: 'UNKNOWN', unavailableCode: 'ASSURANCE_EXPIRED' };
  }
  // An unrecognized bridge value must never contribute to a passing summary.
  if (!assuranceStatuses.includes(health.status)) {
    return { status: 'UNKNOWN', unavailableCode: 'ASSURANCE_INVALID' };
  }
  return health;
}

export function assuranceError(error: unknown): string {
  const code = (error as { code?: unknown } | null)?.code;
  return typeof code === 'string' && Object.hasOwn(assuranceReasons, code) ? code : 'VERIFIER_UNAVAILABLE';
}

export function useAssurance(scope: AssuranceScope | undefined, bridge: Partial<AssuranceBridge> | undefined) {
  const [review, setReview] = useState<AssuranceReview | null>(null);
  const [error, setError] = useState<string | undefined>();
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    setReview(null);
    setError(undefined);
    if (!scope || !bridge?.getApplicationAssurance) return;

    let active = true;
    void bridge.getApplicationAssurance(scope).then(result => {
      if (active && result && sameScope(result.source, scope)) {
        setReview(result);
        setNow(Date.now());
      }
    }, failure => {
      if (active) setError(assuranceError(failure));
    });
    return () => { active = false; };
  }, [scope, bridge]);

  const current = scope && review && sameScope(review.source, scope) ? review : null;
  useEffect(() => {
    const deadlines = [current?.application, ...(current?.rows ?? [])]
      .flatMap(item => typeof item?.validUntilMs === 'number' && item.validUntilMs > now ? [item.validUntilMs] : []);
    if (!deadlines.length) return;
    const next = Math.min(...deadlines);
    const delay = Math.min(2_147_483_647, Math.max(0, next - Date.now()));
    const timer = setTimeout(() => setNow(Date.now()), delay);
    return () => clearTimeout(timer);
  }, [current, now]);

  return { review: current, now, error };
}
