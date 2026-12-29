import { useEffect, useState } from 'react';
import { discoveryCopy, enDiscoveryCopy, type DiscoveryCopy } from './discovery-copy';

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

export const assuranceSummaries: Record<AssuranceStatus, string> = enDiscoveryCopy.summaries;

export const assuranceReasons: Record<string, string> = enDiscoveryCopy.reasons;

export function reasonText(code: string, copy: DiscoveryCopy = discoveryCopy()): string {
  const reasons: Record<string, string> = copy.reasons;
  return Object.hasOwn(reasons, code) ? reasons[code] : code;
}

export function describeFinding(
  { code, capabilityId }: Finding,
  copy: DiscoveryCopy = discoveryCopy(),
): { description: string; capabilityId?: string } {
  const capabilities: Record<string, string> = copy.egressCapabilities;
  if (code === 'POSSIBLE_EGRESS' && capabilityId) {
    if (Object.hasOwn(capabilities, capabilityId)) {
      return { description: capabilities[capabilityId], capabilityId };
    }
    if (capabilityId.startsWith('net:https://')) {
      return { description: capabilities['net.https'], capabilityId };
    }
  }
  return { description: reasonText(code, copy), capabilityId };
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
