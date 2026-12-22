import { useEffect, useState } from 'react';
import { AppState, type AppStateStatus } from 'react-native';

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

export const assuranceReasons: Record<string, string> = {
  NATIVE_RUNTIME: 'Native workload',
  UNKNOWN_PROFILE: 'Unknown workload profile',
  UNKNOWN_HOST_CAPABILITY_CATALOG: 'Host capability catalog could not be verified',
  UNIMPLEMENTED_HOST_CAPABILITY: 'Host capability is not implemented',
  POSSIBLE_EGRESS: 'Capability may send data outside the Actr system',
  UI_OUTPUT: 'Keel declares interface output',
  UNCLASSIFIED_CAPABILITY: 'Capability has no classification',
  UNVERIFIED_PACKAGE_ARTIFACT: 'Signed package artifact is not available to the Verifier',
  UNVERIFIED_HOST_EVIDENCE: 'Package declarations passed precheck; Host runtime was not independently verified',
  EVIDENCE_UNAVAILABLE: 'This Actr has not reported evidence',
  EVIDENCE_INVALID: 'Actr evidence could not be verified',
  ASSURANCE_PENDING: 'Waiting for a signed conclusion',
  ASSURANCE_EXPIRED: 'The signed conclusion has expired',
  ASSURANCE_INVALID: 'The signed conclusion could not be verified',
  ASSURANCE_QUERY_LIMIT: 'The batch limit was reached before this instance could be checked',
  PACKAGE_UNCONFIRMED: 'This candidate is not confirmed as an instance of the selected package',
  MEMBERS_UNCONFIRMED: 'Application members are unconfirmed',
  MEMBER_ASSURANCE_UNAVAILABLE: 'A member lacks a current signed conclusion',
  VERIFIER_NOT_CONFIGURED: 'This application has no Verifier to check package permissions.',
  VERIFIER_UNAVAILABLE: 'The Verifier is unavailable',
  VERIFIER_TRUST_INVALID: 'The Verifier configuration or connection could not be verified',
  POLICY_UNSUPPORTED: 'The application precheck policy changed or is unavailable',
  STATE_CHANGED: 'Actr state changed. Refresh the graph.',
  discovery_service_changed: 'The Service connection changed. Refresh the graph.',
  PERMISSION_DENIED: 'You do not have access to this evidence',
  UNAUTHENTICATED: 'The Front identity could not be authenticated',
};

function isVisible(state: AppStateStatus | null): boolean {
  // The macOS renderer runs in a non-activating process.
  return state == null || state === 'active' || state === 'unknown';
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
    if (!scope || !bridge?.getApplicationAssurance) {
      setReview(null);
      setError(undefined);
      return;
    }

    let visible = isVisible(AppState.currentState);
    let generation = 0;
    const update = async () => {
      const round = ++generation;
      setReview(null);
      setError(undefined);
      if (!visible) return;
      try {
        const result = await bridge.getApplicationAssurance!(scope);
        if (round === generation && result && sameScope(result.source, scope)) {
          setReview(result);
          setNow(Date.now());
        }
      } catch (failure) {
        if (round === generation) setError(assuranceError(failure));
      }
    };
    const visibility = AppState.addEventListener('change', state => {
      if (visible === isVisible(state)) return;
      visible = isVisible(state);
      void update();
    });
    void update();
    return () => {
      generation += 1;
      visibility.remove();
    };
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
