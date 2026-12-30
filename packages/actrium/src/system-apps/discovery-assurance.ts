import { useEffect, useState } from 'react';

export type AssuranceScope = {
  tabId: string;
  sourceTabId: string;
  sourceBindingId: string;
  discoveryId: string;
};

export const assuranceStatuses = ['CONTROLLED', 'PRECHECK_CONTROLLED', 'UNCONTROLLED'] as const;
// Legacy signatures and unavailable rows can still carry UNKNOWN.
export type AssuranceStatus = typeof assuranceStatuses[number] | 'UNKNOWN';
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
  CONTROLLED: 'No permissions were found to send or save your data outside this app, and the device or server running it has been independently verified.',
  PRECHECK_CONTROLLED: 'No known permissions were found to send or save your data outside this app, but full verification is incomplete.',
  UNKNOWN: 'No current verification result is available.',
  UNCONTROLLED: 'One or more permissions or runtime conditions go beyond keeping your data inside this app.',
};

export const assuranceReasons: Record<string, string> = {
  NATIVE_RUNTIME: 'Runs directly on the device or server without verifiable privacy isolation.',
  CONFIDENTIAL_RUNTIME_VERIFIED: 'Current confidential runtime admission verified.',
  CONFIDENTIAL_RUNTIME_SCOPE: 'Deployment and GPU lease commitment',
  UNKNOWN_PROFILE: 'Uses an unrecognized runtime type, so its permissions cannot be verified.',
  UNKNOWN_HOST_CAPABILITY_CATALOG: 'The permissions available on this device or server could not be verified.',
  UNKNOWN_HOST_COMPONENT: 'Uses an interface component not recognized by the verifier.',
  UNIMPLEMENTED_HOST_CAPABILITY: 'Requests a device permission that is not supported',
  POSSIBLE_EGRESS: 'Can send or save your data outside this app',
  UI_OUTPUT: 'Displays user interface on your screen.',
  UNCLASSIFIED_CAPABILITY: 'Requests a permission with unknown privacy impact',
  UNVERIFIED_PACKAGE_ARTIFACT: 'Signed package archive was not available to the verifier.',
  UNVERIFIED_HOST_EVIDENCE: assuranceSummaries.PRECHECK_CONTROLLED,
  EVIDENCE_UNAVAILABLE: 'This component has not reported its verification status yet.',
  EVIDENCE_INVALID: 'Runtime verification report could not be validated.',
  ASSURANCE_PENDING: 'A signed verification result is not available yet.',
  ASSURANCE_EXPIRED: 'Verification check expired. Refresh to check again.',
  ASSURANCE_INVALID: 'Verification signature could not be validated.',
  ASSURANCE_QUERY_LIMIT: 'Too many instances to verify in a single check.',
  MEMBERS_UNCONFIRMED: 'Application membership is not confirmed remotely.',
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
  'net.https': 'Can send your data to external websites or online services',
  'net.http': 'Can send your data to external destinations without encryption',
  'fs.data.read-write': 'Can read and modify persistent files on the device or server across restarts',
  'wasi.data.read-write': 'Can read and modify persistent files in a granted folder across restarts',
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
  if (health.status !== 'UNKNOWN' && !assuranceStatuses.includes(health.status)) {
    return { status: 'UNKNOWN', unavailableCode: 'ASSURANCE_INVALID' };
  }
  return health;
}

export function assuranceError(error: unknown): string {
  const code = (error as { code?: unknown } | null)?.code;
  return typeof code === 'string' && Object.hasOwn(assuranceReasons, code) ? code : 'VERIFIER_UNAVAILABLE';
}

function nextExpiry(review: AssuranceReview, now: number) {
  return Math.min(...[review.application, ...review.rows]
    .flatMap(item => typeof item?.validUntilMs === 'number' && item.validUntilMs > now ? [item.validUntilMs] : []));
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
    let timer: ReturnType<typeof setTimeout> | undefined;
    let retryMs = 2_000;
    const schedule = (delay: number, retry: boolean) => {
      if (retry) delay = Math.min(delay, retryMs);
      retryMs = retry ? Math.min(30_000, retryMs * 2) : 2_000;
      if (Number.isFinite(delay)) timer = setTimeout(() => update(true), Math.min(2_147_483_647, delay));
    };
    const update = async (refresh: boolean) => {
      const fail = (code: string) => {
        if (refresh && code === 'VERIFIER_UNAVAILABLE') {
          schedule(Infinity, true);
          return;
        }
        setReview(null);
        setError(code);
      };
      try {
        const result = await bridge.getApplicationAssurance!(scope);
        if (!active) return;
        if (!result || !sameScope(result.source, scope)) return fail('ASSURANCE_INVALID');
        if (!result.rows.length && result.application?.unavailableCode === 'VERIFIER_UNAVAILABLE') {
          return fail('VERIFIER_UNAVAILABLE');
        }

        const time = Date.now();
        setReview(result);
        setNow(time);
        setError(undefined);
        // The runtime normally renews in the last third of the lifetime.
        // Leave time for a retry, and bound requests if the deadline hasn't moved.
        const remaining = nextExpiry(result, time) - time;
        const delay = Math.max(1_000, remaining - Math.min(10_000, remaining / 4));
        schedule(delay, result.rows.some(row => row.unavailableCode === 'ASSURANCE_EXPIRED'));
      } catch (failure) {
        if (active) fail(assuranceError(failure));
      }
    };
    void update(false);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [scope, bridge]);

  const current = scope && review && sameScope(review.source, scope) ? review : null;
  useEffect(() => {
    // Enforce the signed deadline even if a background request stalls.
    if (!current) return;
    const next = nextExpiry(current, now);
    if (!Number.isFinite(next)) return;
    const delay = Math.min(2_147_483_647, Math.max(0, next - Date.now()));
    const timer = setTimeout(() => setNow(Date.now()), delay);
    return () => clearTimeout(timer);
  }, [current, now]);

  const checking = !!scope && !!bridge?.getApplicationAssurance && !current && !error;
  return { review: current, now, error, checking };
}
