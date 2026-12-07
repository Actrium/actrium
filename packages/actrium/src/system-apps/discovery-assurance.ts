import { useEffect, useState } from 'react';
import { AppState, type AppStateStatus } from 'react-native';

export type AssuranceScope = {
  tabId: string;
  sourceTabId: string;
  sourceBindingId: string;
  discoveryId: string;
};

export type AssuranceStatus = 'VERIFIED_GREEN' | 'PRECHECK_GREEN' | 'PRECHECK_YELLOW' | 'PRECHECK_RED' | 'UNVERIFIED';
export type Finding = {
  code: string;
  result: 'CONTROLLED' | 'PRECHECK_CONTROLLED' | 'UNKNOWN' | 'UNCONTROLLED';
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
  UNKNOWN_HOST_CAPABILITY_CATALOG: 'Host build or capability catalog could not be verified',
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
  MEMBERS_UNCONFIRMED: 'Application members are unconfirmed',
  MEMBER_ASSURANCE_UNAVAILABLE: 'A member lacks a current signed conclusion',
  VERIFIER_NOT_CONFIGURED: 'This Realm does not configure a Verifier',
  VERIFIER_UNAVAILABLE: 'The Verifier is unavailable',
  VERIFIER_TRUST_INVALID: 'The Verifier configuration or connection could not be verified',
  POLICY_UNSUPPORTED: 'The Realm precheck policy changed or is unavailable',
  STATE_CHANGED: 'Actr state changed. Refresh the graph.',
  discovery_service_changed: 'The Service connection changed. Refresh the graph.',
  PERMISSION_DENIED: 'You do not have access to this evidence',
  UNAUTHENTICATED: 'The Front identity could not be authenticated',
};

const QUERY_PERIOD_MS = 10_000;

function mayPoll(state: AppStateStatus | null): boolean {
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
  if (!health) return { status: 'UNVERIFIED' };
  if (typeof health.validUntilMs === 'number' && health.validUntilMs <= now) {
    return { status: 'UNVERIFIED', unavailableCode: 'ASSURANCE_EXPIRED' };
  }
  return health;
}

const statusWeakness: Record<AssuranceStatus, number> = {
  VERIFIED_GREEN: 0,
  PRECHECK_GREEN: 1,
  PRECHECK_YELLOW: 2,
  UNVERIFIED: 3,
  PRECHECK_RED: 4,
};

/**
 * Summarize the desktop's live Front + Service Attach from their already
 * verified, expiry-checked node conclusions when the Verifier leaves
 * server-side application membership unconfirmed.
 */
export function summarizeLocalAttach(
  front: Health | null | undefined,
  service: Health | null | undefined,
  now: number,
): Health {
  const f = effectiveHealth(front, now);
  const s = effectiveHealth(service, now);
  const validDeadlines = [f, s]
    .filter(item => item.status !== 'UNVERIFIED' && typeof item.validUntilMs === 'number')
    .map(item => item.validUntilMs as number);
  const validUntilMs = validDeadlines.length > 0 ? Math.min(...validDeadlines) : null;

  if (f.status === 'PRECHECK_RED' || s.status === 'PRECHECK_RED') {
    return { status: 'PRECHECK_RED', validUntilMs };
  }
  if (f.status === 'UNVERIFIED' || s.status === 'UNVERIFIED') {
    const unavailableCode =
      (f.status === 'UNVERIFIED' ? f.unavailableCode : undefined)
      ?? (s.status === 'UNVERIFIED' ? s.unavailableCode : undefined);
    return { status: 'UNVERIFIED', unavailableCode, validUntilMs: null };
  }
  const status = statusWeakness[s.status] > statusWeakness[f.status] ? s.status : f.status;
  return { status, validUntilMs };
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
    setNow(Date.now());
    if (!scope || !bridge?.getApplicationAssurance) return;

    let active = true;
    let running = false;
    let visible = mayPoll(AppState.currentState);
    let generation = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const update = async () => {
      if (!active || running || !visible) return;
      running = true;
      const round = generation;
      const start = Date.now();
      let repeat = true;
      try {
        const result = await bridge.getApplicationAssurance!(scope);
        if (active && round === generation && visible && result && sameScope(result.source, scope)) {
          setReview(result);
          setError(undefined);
          setNow(Date.now());
          repeat = result.application?.unavailableCode !== 'VERIFIER_NOT_CONFIGURED';
        }
      } catch (failure) {
        if (active && round === generation) {
          setReview(null);
          const code = assuranceError(failure);
          setError(code);
          repeat = code !== 'discovery_service_changed' && code !== 'STATE_CHANGED';
        }
      } finally {
        running = false;
      }
      if (active && visible && (round !== generation || repeat)) {
        timer = setTimeout(update, round !== generation ? 0 : Math.max(0, QUERY_PERIOD_MS - (Date.now() - start)));
      }
    };
    const visibility = AppState.addEventListener('change', state => {
      visible = mayPoll(state);
      generation += 1;
      clearTimeout(timer);
      setReview(null);
      setNow(Date.now());
      if (visible) void update();
    });
    void update();
    return () => {
      active = false;
      clearTimeout(timer);
      visibility.remove();
    };
  }, [scope, bridge]);

  const current = scope && review && sameScope(review.source, scope) ? review : null;
  useEffect(() => {
    const deadlines = [current?.application, ...(current?.rows ?? [])]
      .flatMap(item => typeof item?.validUntilMs === 'number' && item.validUntilMs > now ? [item.validUntilMs] : []);
    if (!deadlines.length) return;
    const next = Math.min(...deadlines);
    const timer = setTimeout(() => setNow(Math.max(next, Date.now())), Math.max(0, next - Date.now()));
    return () => clearTimeout(timer);
  }, [current, now]);

  return { review: current, now, error };
}
