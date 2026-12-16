import React from 'react';
import { afterEach, expect, jest, mock, test } from 'bun:test';
import type { DiscoveryProgressEvent } from './ActrDiscoveryPage';
import type {
  AssuranceBridge, AssuranceReview, AssuranceScope, AssuranceStatus,
} from './discovery-assurance';
import type { DiscoverySnapshot } from './discovery-graph';

type TestNode = {
  children: (string | TestNode)[];
  findAllByType(type: string): TestNode[];
  props: {
    testID?: string;
    accessibilityRole?: string;
    style?: { backgroundColor?: string };
    onPress?: () => void | Promise<void>;
    onLayout?: (event: { nativeEvent: { layout: { width: number } } }) => void;
  };
};
type TestScreen = { root: TestNode; unmount(): void };
const { act, create } = require('react-test-renderer') as {
  act(run: () => void | Promise<void>): Promise<void>;
  create(element: React.ReactElement): TestScreen;
};

const sources = [
  { tabId: 'app-tab-a', bindingId: 'binding-a', title: 'First app', realm: 'first@localhost' },
  { tabId: 'app-tab-b', bindingId: 'binding-b', title: 'Second app', realm: 'second@localhost' },
];
let query: AssuranceBridge['getApplicationAssurance'];
let detail: AssuranceBridge['queryActrAssuranceDetail'];
let queryCount = 0;
let downstream: string[] | undefined;
const bridge = {
  listDiscoveryTabs: async () => sources,
  discover: async (_tab: string, sourceTabId: string, _binding: string, request: number): Promise<DiscoverySnapshot> => ({
    discoveryId: 'discovery-' + request,
    realm: sources.find(source => source.tabId === sourceTabId)!.realm,
    app: { displayName: 'Echo Chat', providerId: 'provider.example', profileSequence: '42' },
    frontPackage: 'a',
    primaryPackage: 'b',
    connection: { frontId: 'front-' + sourceTabId, serviceId: 'service-' + sourceTabId, kind: 'attach' },
    packages: [
      { reference: 'a', actrType: 'Front', dependencies: [{ alias: 'service', targetPackage: 'b' }] },
      { reference: 'b', actrType: 'Echo', dependencies: downstream ? [{ alias: 'worker', targetPackage: 'c' }] : [] },
      ...(downstream ? [{ reference: 'c', actrType: 'Worker', dependencies: [] }] : []),
    ],
    instances: [
      { actrType: 'Front', actrIds: [], limitReached: false },
      { actrType: 'Echo', actrIds: [], limitReached: false },
      ...(downstream ? [{ actrType: 'Worker', actrIds: downstream, limitReached: false }] : []),
    ],
  }),
  getApplicationAssurance: (scope: AssuranceScope) => {
    queryCount += 1;
    return query(scope);
  },
  queryActrAssuranceDetail: (input: Parameters<typeof detail>[0]) => detail(input),
};

const reactEnvironment = globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT?: boolean };
reactEnvironment.IS_REACT_ACT_ENVIRONMENT = true;
// The macOS renderer process never becomes the active application.
mock.module('react-native', () => ({
  Platform: { OS: 'macos' },
  AppState: { currentState: 'unknown', addEventListener: () => ({ remove() {} }) },
  Animated: {
    Value: class {},
    View: 'AnimatedView',
    timing: () => ({}),
    loop: () => ({ start() {}, stop() {} }),
  },
  NativeModules: { RealmService: bridge },
  NativeEventEmitter: class {
    addListener() { return { remove() {} }; }
  },
  StyleSheet: { create: <T,>(value: T) => value },
  View: 'View',
  Text: 'Text',
  ScrollView: 'ScrollView',
  Pressable: 'Pressable',
}));
const { discoveredPackages, summarizeDiscovery, topologyLayout } = await import('./discovery-graph');
const { ActrDiscoveryPage } = await import('./ActrDiscoveryPage');

let screen: TestScreen | undefined;
function texts(node = screen!.root) {
  return node.findAllByType('Text').map(text => text.children.join(''));
}

const line = (id: string) => screen!.root.findAllByType('View')
  .find(node => node.props.testID === id)?.props.style?.backgroundColor;

const red = '#ff837a';
const light = '#adf2b9';
const deep = '#17ad70';
const node = (id: string) => line('status-' + id);
const front = 'front-app-tab-a';
const service = 'service-app-tab-a';
const appColor = () => line('application-status');
const button = (id: string) => screen!.root.findAllByType('Pressable').find(n => n.props.testID === id);
async function tap(id: string) {
  const target = button(id);
  expect(target?.props.onPress).toBeFunction();
  await act(async () => target!.props.onPress!());
}

async function show(queryFn: AssuranceBridge['getApplicationAssurance']) {
  query = queryFn;
  queryCount = 0;
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" />);
  });
}

async function press(label: string) {
  const button = screen!.root.findAllByType('Pressable').find(node => texts(node).includes(label));
  expect(button?.props.onPress).toBeFunction();
  await act(async () => button!.props.onPress!());
}

afterEach(async () => {
  try {
    if (screen) await act(async () => screen?.unmount());
  } finally {
    screen = undefined;
    downstream = undefined;
    jest.useRealTimers();
  }
});

function review(scope: AssuranceScope, status: AssuranceStatus, ttl = 5_000): AssuranceReview {
  const validUntilMs = Date.now() + ttl;
  return {
    source: scope,
    reviewId: 'review-' + scope.discoveryId,
    application: { status, validUntilMs },
    rows: [{
      actrId: 'front-' + scope.sourceTabId,
      status,
      validUntilMs,
      stateDigestHex: 'current-digest',
      findings: [{ code: 'POSSIBLE_EGRESS', capabilityId: 'net.https', result: 'UNCONTROLLED' }],
    }],
  };
}

test('an independent macOS renderer can discover a Realm without a Verifier', async () => {
  await show(async scope => ({
    ...review(scope, 'UNVERIFIED'),
    rows: [],
    application: { status: 'UNVERIFIED', unavailableCode: 'VERIFIER_NOT_CONFIGURED' },
  }));
  await press('First app');
  expect(appColor()).toBe(red);
  expect(node(front)).toBe(red);
  expect(node(service)).toBe(red);
  expect(texts()).not.toContain('Verifier application assurance');
  await tap('inspect-app');
  expect(texts()).toContain('This Realm has no Verifier to check package permissions.');
  await tap('edge-a-b');
  expect(texts()).toContain('Attach');
  expect(queryCount).toBe(1);
});

test('the Windows bridge supplies the whole graph and distinguishes the RPC connection from candidate instances', async () => {
  downstream = ['worker-one', 'worker-two'];
  let progress: ((event: DiscoveryProgressEvent) => void) | undefined;
  let finish: (() => void) | undefined;
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      listDiscoveryTabs: async () => [sources[0]],
      subscribeToProgress: listener => {
        progress = listener;
        return { remove() { progress = undefined; } };
      },
      discover: async (tabId, sourceTabId, bindingId, requestId) => {
        const snapshot = await bridge.discover(tabId, sourceTabId, bindingId, requestId);
        if (!snapshot.connection) throw new Error('The fixture requires a verified connection.');
        const connection = { ...snapshot.connection, kind: 'rpc' as const };
        progress?.({ requestId, update: {
          kind: 'profile', snapshot: { ...snapshot, discoveryId: undefined, connection: undefined, instances: [] },
        } });
        progress?.({ requestId, update: { kind: 'connected', connection } });
        for (const instances of snapshot.instances) {
          progress?.({ requestId, update: { kind: 'instances', instances } });
        }
        await new Promise<void>(resolve => { finish = resolve; });
        return { ...snapshot, connection };
      },
      getApplicationAssurance: async scope => ({
        ...review(scope, 'PRECHECK_GREEN'),
        application: { status: 'UNVERIFIED', unavailableCode: 'MEMBERS_UNCONFIRMED' },
      }),
    }} />);
  });
  await press('First app');
  expect(node('worker-one')).toBe(red);
  expect(node('worker-two')).toBe(red);
  expect(texts()).not.toContain('worker-one');
  await tap('edge-a-b');
  expect(texts()).toContain('RPC');
  await act(async () => finish?.());
  await tap('node-worker-two');
  expect(texts()).toContain('Discovered by type');
  await tap('inspect-app');
  expect(texts()).toContain('1/3 packages covered · 1/4 instances with signed conclusions');
  expect(texts()).toContain('Verifier application assurance');
  expect(texts()).toContain('Application members are unconfirmed');
});

test('a late round from another source cannot color the current nodes', async () => {
  let resolveOld!: () => void;
  await show(scope => {
    if (scope.sourceTabId === 'app-tab-a') {
      return new Promise(resolve => {
        resolveOld = () => resolve(review(scope, 'PRECHECK_GREEN'));
      });
    }
    return Promise.resolve(review(scope, 'PRECHECK_RED'));
  });
  await press('First app');
  await press('Realm Tabs');
  await press('Second app');
  await act(async () => resolveOld());
  expect(node('front-app-tab-b')).toBe(red);
  await tap('node-front-app-tab-b');
  expect(texts()).toContain('Permission precheck failed');
});

test('expiry retracts color and closes open node details', async () => {
  jest.useFakeTimers();
  await show(async scope => review(scope, 'PRECHECK_GREEN', 1_000));
  await press('First app');
  await tap('node-' + front);
  expect(texts()).toContain('Node details');
  await act(async () => {
    jest.advanceTimersByTime(1_000);
  });
  expect(texts()).not.toContain('Package precheck passed (Host unverified)');
  expect(texts()).not.toContain('Node details');
  expect(node(front)).toBe(red);
  await tap('node-' + front);
  expect(texts()).toContain('The signed conclusion has expired');
});

test('signed findings stay visible after raw evidence is denied', async () => {
  detail = async () => {
    throw Object.assign(new Error('Denied'), { code: 'PERMISSION_DENIED' });
  };
  await show(async scope => review(scope, 'PRECHECK_RED'));
  await press('First app');
  await tap('node-' + front);
  await press('Show evidence');
  expect(texts()).toContain('Capability may send data outside the Actr system · net.https');
  expect(texts()).toContain('You do not have access to this evidence');
});

test('a reconnection invalidates colors and details on the next poll', async () => {
  jest.useFakeTimers();
  await show(async scope => {
    if (queryCount === 1) return review(scope, 'PRECHECK_GREEN', 20_000);
    throw Object.assign(new Error('Reconnected'), { code: 'discovery_service_changed' });
  });
  await press('First app');
  await tap('node-' + front);
  expect(texts()).toContain('Node details');
  await act(async () => {
    jest.advanceTimersByTime(10_000);
  });
  expect(queryCount).toBe(2);
  expect(texts()).not.toContain('Package precheck passed (Host unverified)');
  expect(texts()).not.toContain('Node details');
  expect(appColor()).toBe(red);
  await tap('inspect-app');
  expect(texts()).toContain('The Service connection changed. Refresh the graph.');
});

test('distinguishes verified green from package precheck green and explains unverified findings', async () => {
  await show(async scope => {
    const validUntilMs = Date.now() + 5_000;
    return {
      source: scope,
      reviewId: 'review-' + scope.discoveryId,
      application: { status: 'PRECHECK_GREEN', validUntilMs },
      rows: [
        {
          actrId: 'front-' + scope.sourceTabId,
          status: 'PRECHECK_GREEN',
          validUntilMs,
          stateDigestHex: 'front-digest',
          findings: [{ code: 'UNVERIFIED_HOST_EVIDENCE', result: 'PRECHECK_CONTROLLED' }],
        },
        {
          actrId: 'service-' + scope.sourceTabId,
          status: 'VERIFIED_GREEN',
          validUntilMs,
          stateDigestHex: 'service-digest',
          findings: [],
        },
      ],
    };
  });
  await press('First app');
  expect(node(front)).toBe(light);
  expect(node(service)).toBe(deep);
  expect(appColor()).toBe(light);
  await tap('node-' + front);
  expect(texts()).toContain('Package declarations passed precheck; Host runtime was not independently verified');
});

test('renders a complete local precheck while the Verifier leaves membership unconfirmed', async () => {
  let round = 0;
  await show(async scope => {
    round += 1;
    if (round === 2) {
      throw Object.assign(new Error('Reconnected'), { code: 'discovery_service_changed' });
    }
    const validUntilMs = Date.now() + 5_000;
    return {
      source: scope,
      reviewId: 'review-' + scope.discoveryId,
      application: { status: 'UNVERIFIED', unavailableCode: 'MEMBERS_UNCONFIRMED', validUntilMs: null },
      rows: [
        {
          actrId: 'front-' + scope.sourceTabId,
          status: 'VERIFIED_GREEN',
          validUntilMs,
          stateDigestHex: 'front-digest',
          findings: [],
        },
        {
          actrId: 'service-' + scope.sourceTabId,
          status: 'PRECHECK_GREEN',
          validUntilMs,
          stateDigestHex: 'service-digest',
          findings: [{ code: 'UNVERIFIED_HOST_EVIDENCE', result: 'PRECHECK_CONTROLLED' }],
        },
      ],
    };
  });
  await press('First app');
  expect(appColor()).toBe(light);
  await tap('inspect-app');
  expect(texts()).toContain('Application members are unconfirmed');
  expect(texts()).toContain('2/2 packages covered · 2/2 instances with signed conclusions');
  expect(texts()).toContain('Package precheck passed (Host unverified)');

  // Switching to another source tab invalidates the previous coverage.
  await press('Realm Tabs');
  await press('Second app');
  expect(texts()).not.toContain('2/2 packages covered · 2/2 instances with signed conclusions');
  expect(appColor()).toBe(red);
  await tap('inspect-app');
  expect(texts()).toContain('The Service connection changed. Refresh the graph.');
});

function graphReview(scope: AssuranceScope, nodes: [string, AssuranceStatus][]): AssuranceReview {
  const result = review(scope, 'PRECHECK_GREEN');
  return {
    ...result,
    application: { status: 'UNVERIFIED', unavailableCode: 'MEMBERS_UNCONFIRMED' },
    rows: [
      ['front-' + scope.sourceTabId, 'PRECHECK_GREEN'],
      ['service-' + scope.sourceTabId, 'PRECHECK_GREEN'],
      ...nodes,
    ].map(([actrId, status]) => ({
      actrId,
      status: status as AssuranceStatus,
      stateDigestHex: 'digest-' + actrId,
      validUntilMs: Date.now() + 5_000,
      findings: status === 'PRECHECK_RED'
        ? [{ code: 'POSSIBLE_EGRESS', capabilityId: 'net.https', result: 'UNCONTROLLED' }]
        : [],
    })),
  };
}

test('a red transitive node colors the application and links to its signed finding', async () => {
  downstream = ['worker-one'];
  await show(async scope => graphReview(scope, [['worker-one', 'PRECHECK_RED']]));
  await press('First app');
  expect(appColor()).toBe(red);
  expect(node('worker-one')).toBe(red);
  await tap('inspect-app');
  expect(texts()).toContain('3/3 packages covered · 3/3 instances with signed conclusions');
  await press('View finding · c · worker-one');
  expect(texts()).toContain('Capability may send data outside the Actr system · net.https');
});

test('an undiscovered package stays in the graph and leaves the application pending', async () => {
  downstream = [];
  await show(async scope => graphReview(scope, []));
  await press('First app');
  expect(texts()).toContain('Worker');
  expect(appColor()).toBe(red);
  expect(node('missing-c')).toBe(red);
  await tap('node-missing-c');
  expect(texts()).toContain('No instances discovered');
  await tap('inspect-app');
  expect(texts()).toContain('2/3 packages covered · 2/2 instances with signed conclusions');
  expect(texts()).toContain('Unverified');
  expect(node(front)).toBe(light);
  expect(node(service)).toBe(light);
});

test('two instances of the same package have distinct IDs and either can color the application', async () => {
  downstream = ['worker-one', 'worker-two', 'worker-two'];
  await show(async scope => graphReview(scope, [['worker-one', 'PRECHECK_GREEN'], ['worker-two', 'PRECHECK_RED']]));
  await press('First app');
  expect(node('worker-one')).toBe(light);
  expect(node('worker-two')).toBe(red);
  expect(texts()).toContain('Worker · 1');
  expect(texts()).toContain('Worker · 2');
  expect(appColor()).toBe(red);
  await tap('inspect-app');
  expect(texts()).toContain('3/3 packages covered · 4/4 instances with signed conclusions');
  await tap('node-worker-two');
  expect(texts()).toContain('worker-two');
  expect(texts()).toContain('Capability may send data outside the Actr system · net.https');
});

test('a red unpinned candidate, expired claim, or limited lookup cannot count as complete', async () => {
  downstream = ['worker-one'];
  const scope = { tabId: 'system', sourceTabId: 'app-tab-a', sourceBindingId: 'binding-a', discoveryId: 'discovery-1' };
  const snapshot = await bridge.discover('system', 'app-tab-a', 'binding-a', 1);
  const packages = discoveredPackages(snapshot);
  const result = graphReview(scope, [['worker-one', 'PRECHECK_RED']]);
  const now = Date.now();
  expect(summarizeDiscovery(packages, result.rows, now).health.status).toBe('PRECHECK_RED');
  result.rows[2].findings.push({ code: 'UNVERIFIED_PACKAGE_ARTIFACT', result: 'UNKNOWN' });
  expect(summarizeDiscovery(packages, result.rows, now).health.status).toBe('UNVERIFIED');
  result.rows[2].findings.length = 0;
  result.rows[2].status = 'PRECHECK_GREEN';
  expect(summarizeDiscovery(packages, result.rows, now).health.status).toBe('PRECHECK_GREEN');
  snapshot.instances[2].limitReached = true;
  expect(summarizeDiscovery(discoveredPackages(snapshot), result.rows, now).health.status).toBe('UNVERIFIED');
  snapshot.instances[2].limitReached = false;
  expect(summarizeDiscovery(packages, result.rows, now + 5_000).health.status).toBe('UNVERIFIED');
});

test('precheck and connection have independent colors and inspectable targets', async () => {
  downstream = ['worker-one'];
  await show(async scope => graphReview(scope, [['worker-one', 'PRECHECK_RED']]));
  await press('First app');
  expect(node(front)).toBe(light);
  expect(node('worker-one')).toBe(red);
  await tap('edge-a-b');
  expect(texts()).toContain(front);
  expect(texts()).toContain(service);
  expect(texts()).toContain('Attach');
  await tap('edge-b-c');
  expect(texts()).toContain('b → c');
  expect(texts()).toContain('Declared by the App Profile. No live connection has been confirmed.');
  await tap('node-worker-one');
  expect(texts()).toContain('worker-one');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"kind": "attach"'))).toBe(true);
  await press('Realm Tabs');
  await press('Second app');
  expect(texts()).not.toContain(front);
  expect(texts()).not.toContain('worker-one');
});

test('a profile without a connection keeps cycles and never authenticates candidates', async () => {
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      listDiscoveryTabs: bridge.listDiscoveryTabs,
      discover: async (...args) => {
        const snapshot = await bridge.discover(...args);
        snapshot.packages[1].dependencies.push({ alias: 'back', targetPackage: 'a' });
        snapshot.instances[1].actrIds.push('candidate');
        return { ...snapshot, connection: undefined, discoveryId: undefined };
      },
    }} />);
  });
  await press('First app');
  await tap('node-candidate');
  expect(texts()).toContain('Discovered by type');
  await tap('edge-b-a');
  expect(texts()).toContain('b → a');
  expect(texts()).toContain('back');
  expect(texts()).not.toContain('Authenticated channel');
  await tap('node-candidate');
  expect(texts()).toContain('Primary Service');
  await tap('inspect-app');
  expect(texts()).toContain('Application details');
});

test('unconfirmed package membership stays unverified and refresh closes inspection', async () => {
  downstream = ['worker'];
  await show(async scope => {
    const result = graphReview(scope, [['worker', 'PRECHECK_GREEN']]);
    result.rows[2].findings.push({ code: 'UNVERIFIED_PACKAGE_ARTIFACT', result: 'UNKNOWN' });
    return result;
  });
  await press('First app');
  expect(node('worker')).toBe(red);
  expect(appColor()).toBe(red);
  await tap('edge-a-b');
  await press('Raw JSON');
  await press('Refresh');
  expect(texts()).not.toContain('Hide JSON');
  expect(texts()).not.toContain(front);
});

test('discovery progress and lookup failure never imply an RPC error', async () => {
  let progress: ((event: DiscoveryProgressEvent) => void) | undefined;
  let finish!: () => void;
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      listDiscoveryTabs: bridge.listDiscoveryTabs,
      subscribeToProgress: listener => {
        progress = listener;
        return { remove() { progress = undefined; } };
      },
      discover: async (...args) => {
        const snapshot = await bridge.discover(...args);
        progress?.({ requestId: args[3], update: {
          kind: 'profile', snapshot: { ...snapshot, instances: [], connection: undefined, discoveryId: undefined },
        } });
        await new Promise<void>(resolve => { finish = resolve; });
        snapshot.instances[1].errorMessage = 'Lookup timed out';
        return { ...snapshot, discoveryId: undefined };
      },
    }} />);
  });
  await press('First app');
  expect(node('missing-a')).toBe(red);
  await tap('node-missing-a');
  expect(texts()).toContain('Discovering instances…');
  await act(async () => finish());
  expect(appColor()).toBe(red);
  await tap('node-' + service);
  expect(texts()).toContain('Lookup timed out');
  expect(texts()).toContain('Authenticated endpoint');
});

test('a missing Verifier does not imply that a channel was authenticated', async () => {
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      ...bridge,
      discover: async (...args) => ({ ...await bridge.discover(...args), connection: undefined }),
      getApplicationAssurance: async () => { throw Object.assign(new Error(), { code: 'VERIFIER_NOT_CONFIGURED' }); },
    }} />);
  });
  await press('First app');
  expect(appColor()).toBe(red);
  await tap('inspect-app');
  expect(texts()).toContain('This Realm has no Verifier to check package permissions.');
  await tap('edge-a-b');
  expect(texts()).not.toContain('Authenticated channel');
});

test('the outer view shows only names, colors and controls, with metadata in the drawer', async () => {
  await show(async scope => graphReview(scope, []));
  await press('First app');
  expect(texts()).toContain('Echo Chat');
  for (const field of [front, service, 'first@localhost', 'provider.example', 'Raw JSON', 'Application details']) {
    expect(texts()).not.toContain(field);
  }
  await tap('inspect-app');
  expect(texts()).toContain('first@localhost');
  expect(texts()).toContain('provider.example');
  expect(texts()).toContain('42');
  await press('Close');
  expect(texts()).not.toContain('Application details');
  await press('−');
  await press('Fit');
  await press('+');
  expect(appColor()).toBe(light);
});

test('native conclusions are yellow, while all verified nodes give a dark green summary', async () => {
  let native = true;
  await show(async scope => {
    const result = graphReview(scope, []);
    result.rows[0].status = 'VERIFIED_GREEN';
    result.rows[1].status = native ? 'PRECHECK_YELLOW' : 'VERIFIED_GREEN';
    return result;
  });
  await press('First app');
  expect(node(service)).toBe('#ffd36c');
  expect(appColor()).toBe('#ffd36c');
  native = false;
  await press('Refresh');
  expect(appColor()).toBe(deep);
});

test('layers follow dependencies independent of profile order and keep shared and cyclic links', async () => {
  downstream = ['worker'];
  const snapshot = await bridge.discover('system', 'app-tab-a', 'binding-a', 1);
  snapshot.packages.unshift({ reference: 'd', actrType: 'Leaf', dependencies: [{ alias: 'back', targetPackage: 'b' }] });
  snapshot.packages.push({ reference: 'e', actrType: 'Cache', dependencies: [{ alias: 'leaf', targetPackage: 'd' }] });
  snapshot.packages.find(p => p.reference === 'b')!.dependencies.push({ alias: 'cache', targetPackage: 'e' });
  snapshot.packages.find(p => p.reference === 'c')!.dependencies.push({ alias: 'leaf', targetPackage: 'd' });
  const { groups, paths } = topologyLayout(discoveredPackages(snapshot), snapshot.connection);
  const y = (name: string) => groups.find(g => g.item.reference === name)!.y;
  expect(y('a')).toBeLessThan(y('b'));
  expect(y('b')).toBeLessThan(y('c'));
  expect(y('c')).toBe(y('e'));
  expect(y('c')).toBeLessThan(y('d'));
  expect(paths.filter(p => p.link.target === 'd')).toHaveLength(2);
  expect(paths.filter(p => p.link.connected)).toHaveLength(1);
  expect(paths.some(p => p.link.source === 'd' && p.link.target === 'b')).toBe(true);
});

test('raw evidence is requested only on demand and a stale response cannot follow selection', async () => {
  let resolve!: () => void;
  let calls = 0;
  detail = async input => {
    calls++;
    await new Promise<void>(finish => { resolve = finish; });
    return { reviewId: input.reviewId, evidence: {
      actrId: front, stateDigestHex: input.expectedStateDigestHex, verifierUrl: 'https://example.test',
      expiresAtMs: Date.now() + 10_000, workloadProfile: 'keel', findings: [], requestedCapabilities: [], components: [],
    } };
  };
  await show(async scope => graphReview(scope, []));
  await press('First app');
  await tap('node-' + front);
  expect(calls).toBe(0);
  const showButton = screen!.root.findAllByType('Pressable').find(n => texts(n).includes('Show evidence'));
  await act(() => { void showButton!.props.onPress!(); });
  expect(calls).toBe(1);
  await tap('node-' + service);
  await act(async () => resolve());
  expect(texts()).not.toContain('keel');
  expect(texts()).toContain(service);
});

test('a shared type never duplicates an ActrId or replaces its connected package', async () => {
  const snapshot = await bridge.discover('system', 'app-tab-a', 'binding-a', 1);
  snapshot.packages[1].actrType = 'Front';
  snapshot.instances = [{ actrType: 'Front', actrIds: [front, service, 'third'], limitReached: false }];
  const items = discoveredPackages(snapshot);
  expect(items.flatMap(item => item.instances.map(i => i.id)).sort()).toEqual([front, service, 'third'].sort());
  expect(items[1].instances[0]).toEqual({ id: service, connected: true });
});
