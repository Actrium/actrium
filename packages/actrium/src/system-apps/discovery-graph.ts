import { effectiveHealth, type AssuranceStatus, type Health, type NodeHealth } from './discovery-assurance';

type ProfilePackage = {
  reference: string;
  actrType: string;
  dependencies: { alias: string; targetPackage: string }[];
};

export type InstanceLookup = {
  actrType: string;
  actrIds: string[];
  limitReached: boolean;
  errorMessage?: string;
};

export type DiscoveryConnection = { frontId: string; serviceId: string; kind: 'attach' | 'rpc' };

export type DiscoverySnapshot = {
  realm: string;
  discoveryId?: string;
  frontPackage: string;
  primaryPackage: string;
  packages: ProfilePackage[];
  connection?: DiscoveryConnection;
  instances: InstanceLookup[];
};

type Instance = { id: string; connected: boolean };
export type DiscoveredPackage = ProfilePackage & {
  role?: 'Front Actr' | 'Primary Service';
  lookup?: InstanceLookup;
  instances: Instance[];
};

export function discoveredPackages(snapshot: DiscoverySnapshot): DiscoveredPackage[] {
  const lookups = new Map(snapshot.instances.map(lookup => [lookup.actrType, lookup]));
  const references = new Map(snapshot.packages.map(item => [item.reference, item]));
  // Order the selected packages first and keep the remaining signed references,
  // including shared dependencies, disconnected entries, and cycles.
  const ordered = new Set([snapshot.frontPackage, snapshot.primaryPackage, ...references.keys()]);
  return Array.from(ordered, reference => {
    const item = references.get(reference)!;
    const lookup = lookups.get(item.actrType);
    const front = reference === snapshot.frontPackage;
    const primary = reference === snapshot.primaryPackage;
    const connectedId = front ? snapshot.connection?.frontId : primary ? snapshot.connection?.serviceId : undefined;
    const ids = new Set(connectedId ? [connectedId, ...(lookup?.actrIds ?? [])] : lookup?.actrIds);
    return {
      ...item,
      role: front ? 'Front Actr' : primary ? 'Primary Service' : undefined,
      lookup,
      instances: Array.from(ids, id => ({ id, connected: id === connectedId })),
    };
  });
}

export function summarizeDiscovery(
  packages: DiscoveredPackage[], rows: readonly NodeHealth[], now: number,
) {
  const byId = new Map(rows.map(row => [row.actrId, row]));
  const connectedIds = new Set(packages.flatMap(item => item.instances.filter(instance => instance.connected).map(instance => instance.id)));
  const instances = new Map<string, Health>();
  const red: { id: string; packageReference: string }[] = [];
  let currentConclusions = 0;
  let coveredPackages = 0;
  for (const item of packages) {
    for (const { id } of item.instances) {
      if (instances.has(id)) continue;
      const row = byId.get(id);
      const current = row?.stateDigestHex && (row.validUntilMs ?? 0) > now;
      if (current) currentConclusions += 1;
      // The authenticated connection identifies its endpoints. Other instances
      // only count once a verified package precheck ties their evidence to the
      // signed package selection. Discovery by type supplies no connection proof.
      const packageUnconfirmed = row?.findings.some(finding =>
        finding.code === 'UNVERIFIED_PACKAGE_ARTIFACT' || finding.code === 'NATIVE_RUNTIME',
      );
      const health = current && (!packageUnconfirmed || connectedIds.has(id))
        ? effectiveHealth(row, now)
        : { status: 'UNVERIFIED' as const, unavailableCode: row?.unavailableCode };
      instances.set(id, health);
      if (health.status === 'PRECHECK_RED') red.push({ id, packageReference: item.reference });
    }
    if (item.lookup && !item.lookup.errorMessage && !item.lookup.limitReached && item.instances.length > 0
      && item.instances.every(({ id }) => instances.get(id)?.status !== 'UNVERIFIED')) {
      coveredPackages += 1;
    }
  }
  const results = Array.from(instances.values(), health => health.status);
  let status: AssuranceStatus = 'UNVERIFIED';
  if (red.length) status = 'PRECHECK_RED';
  else if (packages.length > 0 && coveredPackages === packages.length) {
    if (results.includes('PRECHECK_YELLOW')) status = 'PRECHECK_YELLOW';
    else if (results.includes('PRECHECK_GREEN')) status = 'PRECHECK_GREEN';
    else status = 'VERIFIED_GREEN';
  }
  return { instanceHealth: instances, health: { status }, coveredPackages, currentConclusions, totalInstances: instances.size, red };
}
