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
  app?: { displayName?: string; providerId?: string; profileSequence?: string; verifierUrl?: string | null };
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
  // A lookup is by type, not by package reference. Never draw or count the
  // same Actr twice, or assign an authenticated endpoint to a candidate.
  const claimed = new Set([snapshot.connection?.frontId, snapshot.connection?.serviceId]);
  return Array.from(ordered, reference => {
    const item = references.get(reference)!;
    const lookup = lookups.get(item.actrType);
    const front = reference === snapshot.frontPackage;
    const primary = reference === snapshot.primaryPackage;
    const connectedId = front ? snapshot.connection?.frontId : primary ? snapshot.connection?.serviceId : undefined;
    const ids = connectedId ? [connectedId] : [];
    for (const id of lookup?.actrIds ?? []) {
      if (!claimed.has(id)) {
        claimed.add(id);
        ids.push(id);
      }
    }
    return {
      ...item,
      role: front ? 'Front Actr' : primary ? 'Primary Service' : undefined,
      lookup,
      instances: ids.map(id => ({ id, connected: id === connectedId })),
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
        : { status: 'UNVERIFIED' as const, unavailableCode: effectiveHealth(row, now).unavailableCode
            ?? (current && packageUnconfirmed ? 'PACKAGE_UNCONFIRMED' : undefined) };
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

export type Summary = ReturnType<typeof summarizeDiscovery>;

export type Inspection =
  | { kind: 'Overview' }
  | { kind: 'Node'; reference: string; id?: string }
  | { kind: 'Link'; source: string; target: string; aliases: string[]; connected: boolean };

type Link = Extract<Inspection, { kind: 'Link' }>;
export type Point = { x: number; y: number };
export const cardWidth = 186;
export const cardHeight = 64;
const pitch = cardWidth + 16;
const level = cardHeight + 76;

// Keep packages in signed order within each layer. Back edges and shared
// dependencies are routed outside the rows instead of duplicating a subtree.
export function topologyLayout(packages: DiscoveredPackage[], connection?: DiscoveryConnection) {
  const links: Link[] = [];
  const byRef = new Map(packages.map(item => [item.reference, item]));
  const outgoing = new Map<string, Map<string, Link>>();
  for (const item of packages) {
    const targets = new Map<string, Link>();
    outgoing.set(item.reference, targets);
    const add = (target: string, alias?: string) => {
      if (!byRef.has(target)) return;
      let link = targets.get(target);
      if (!link) {
        link = { kind: 'Link', source: item.reference, target, aliases: [], connected: false };
        links.push(link);
        targets.set(target, link);
      }
      if (alias === undefined) link.connected = true;
      else link.aliases.push(alias);
    };
    if (connection && item.role === 'Front Actr' && packages[1]?.role === 'Primary Service') {
      add(packages[1].reference);
    }
    for (const dep of item.dependencies) add(dep.targetPackage, dep.alias);
  }

  const layers: DiscoveredPackage[][] = [];
  const seen = new Set<string>();
  function place(item: DiscoveredPackage, depth: number) {
    if (seen.has(item.reference)) return;
    seen.add(item.reference);
    (layers[depth] ??= []).push(item);
  }
  if (packages[0]) place(packages[0], 0);
  if (packages[1]) place(packages[1], 1);
  for (let i = 0; i < layers.length; i++) {
    for (const item of layers[i]) {
      for (const target of outgoing.get(item.reference)!.keys()) place(byRef.get(target)!, i + 1);
    }
  }
  for (const item of packages) place(item, layers.length);

  const size = (item: DiscoveredPackage) => Math.max(1, item.instances.length) * pitch;
  const widths = layers.map(row => row.reduce((n, item) => n + size(item) + 24, 0) - 24);
  const width = Math.max(pitch, ...widths);
  const groups = layers.flatMap((row, i) => {
    let left = (width - widths[i]) / 2;
    return row.map(item => {
      const group = { item, x: left, y: 32 + i * level, width: size(item) };
      left += group.width + 24;
      return group;
    });
  });
  const positions = new Map(groups.map(group => [group.item.reference, group]));
  let side = width;
  const paths = links.map(link => {
    const from = positions.get(link.source)!;
    const to = positions.get(link.target)!;
    // Only the first cards in the Front and primary groups are connected.
    const a = { x: from.x + (link.connected ? pitch : from.width) / 2, y: from.y + cardHeight };
    const b = { x: to.x + (link.connected ? pitch : to.width) / 2, y: to.y };
    if (to.y === from.y + level) {
      const y = (a.y + b.y) / 2;
      return { link, points: [a, { x: a.x, y }, { x: b.x, y }, b] };
    }
    side += 28;
    return { link, points: [a, { x: a.x, y: a.y + 22 }, { x: side, y: a.y + 22 },
      { x: side, y: b.y - 22 }, { x: b.x, y: b.y - 22 }, b] };
  });
  return { groups, paths, width: side + 16, height: Math.max(1, layers.length) * level };
}
