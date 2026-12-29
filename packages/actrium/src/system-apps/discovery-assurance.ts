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
  CONTROLLED: 'Under the current policy, no permissions were found to send or save your data outside this app.',
  PRECHECK_CONTROLLED: 'Under the current policy, no permissions were found to send or save your data outside this app, but the device or server running it has not been verified.',
  UNKNOWN: 'Under the current policy, we could not verify whether your data can leave this app.',
  UNCONTROLLED: 'Under the current policy, one or more permissions go beyond keeping your data inside this app.',
};

export const assuranceReasons: Record<string, string> = {
  NATIVE_RUNTIME: 'Runs like a normal program on the device, without extra privacy isolation.',
  CONFIDENTIAL_RUNTIME_VERIFIED: 'The confidential computing environment has been verified.',
  CONFIDENTIAL_RUNTIME_SCOPE: 'This check covers this deployment and its current lease.',
  CONFIDENTIAL_OCI_EGRESS_CLOSED: 'Direct outbound network access, saved files, and server logs are blocked.',
  UNKNOWN_PROFILE: "Runs in an unfamiliar way that we don't know how to check.",
  UNKNOWN_HOST_CAPABILITY_CATALOG: "Couldn't check what permissions the device or server gives it.",
  UNKNOWN_HOST_COMPONENT: "Uses an unfamiliar device feature that we can't check.",
  UNIMPLEMENTED_HOST_CAPABILITY: "Wants a device feature that isn't supported",
  POSSIBLE_EGRESS: 'Can send or save your data outside this app',
  UI_OUTPUT: 'Shows content on your screen.',
  UNCLASSIFIED_CAPABILITY: "Wants an unfamiliar permission, so we can't tell if it's private",
  UNVERIFIED_PACKAGE_ARTIFACT: "Couldn't check whether this is the official, unmodified app version.",
  UNVERIFIED_HOST_EVIDENCE: 'Under the current policy, no permissions were found to send or save your data outside this app, but the device or server running it has not been verified.',
  EVIDENCE_UNAVAILABLE: 'Still waiting for this part to report back.',
  EVIDENCE_INVALID: 'Got a broken or untrusted status report from this part.',
  ASSURANCE_PENDING: 'Checking privacy…',
  ASSURANCE_EXPIRED: 'This check is out of date. Refresh to check again.',
  ASSURANCE_INVALID: "This check result couldn't be trusted.",
  ASSURANCE_QUERY_LIMIT: 'Too many parts running at once to check them all.',
  PACKAGE_UNCONFIRMED: "Couldn't confirm which version of the app is running here.",
  MEMBERS_UNCONFIRMED: "Couldn't confirm if there are other parts running in this app.",
  MEMBER_ASSURANCE_UNAVAILABLE: "Some parts of this app haven't been checked yet.",
  VERIFIER_NOT_CONFIGURED: "Privacy checks aren't turned on for this app.",
  VERIFIER_UNAVAILABLE: "Can't reach the privacy check service right now.",
  VERIFIER_TRUST_INVALID: "Couldn't connect safely to the privacy check service.",
  POLICY_UNSUPPORTED: "This app uses newer privacy rules we can't check right now.",
  STATE_CHANGED: 'Something changed while checking. Refresh to try again.',
  discovery_service_changed: 'Connection changed. Refresh to see the latest status.',
  PERMISSION_DENIED: "You don't have access to view the full technical details.",
  UNAUTHENTICATED: "Couldn't verify your session to run this check.",
};

const egressCapabilityDescriptions: Record<string, string> = {
  'net.https': 'Can go online and talk to other websites',
  'net.http': 'Can send unprotected data over the internet',
  'fs.data.read-write': 'Can save files that stay even after you close the app',
  'wasi.data.read-write': 'Can save files that stay even after you close the app',
  'host:file-storage.save': 'Can save files that stay even after you close the app',
  'host:local-storage.setItem': 'Can save info on your device',
  'host:local-storage.replaceItems': 'Can save or change info on your device',
  'host:clipboard.writeText': 'Can copy things to your clipboard',
  'host:clipboard.write': 'Can copy things to your clipboard',
  'host:file-export.save': 'Can save files to your device',
  'host:fs.write': 'Can save files to folders you choose on your device',
  'host:fs.edit': 'Can edit files you open on your device',
  'host:file-reference.write': 'Can save changes back to files you opened',
  'host:file-import.openPreview': 'Can open files in another app',
  'host:speech.recognize': 'Can send voice recordings to turn speech into text',
  'host:tts.speak': 'Can send text to a service that reads it out loud',
  'host:tab.setTitle': 'Can change the tab name at the top',
  'host:oci.guest-log': 'Can keep activity logs on the server',
  'host:wasm.guest-log': 'Can keep activity logs on your device',
  'host:wasm.legacy-rpc': 'Can talk to other parts through an older, unchecked channel',
  'actr.stream.send': 'Can stream data out without standard privacy checks',
};

export function describeFinding({ code, capabilityId }: Finding): { description: string; capabilityId?: string } {
  if (code === 'CONFIDENTIAL_RUNTIME_SCOPE') {
    return { description: assuranceReasons[code] };
  }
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
