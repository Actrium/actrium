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
const { discoveredPackages, summarizeDiscovery } = await import('./discovery-graph');
const { ActrDiscoveryPage } = await import('./ActrDiscoveryPage');

let screen: TestScreen | undefined;
function texts(node = screen!.root) {
  return node.findAllByType('Text').map(text => text.children.join(''));
}

const line = (id: string) => screen!.root.findAllByType('View')
  .find(node => node.props.testID === id)?.props.style?.backgroundColor;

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
  expect(texts()).toContain('a · Front Actr');
  expect(texts()).toContain('Echo');
  expect(texts()).toContain('Verifier not configured');
  expect(texts()).toContain('This Realm has no Verifier to check package permissions.');
  expect(texts()).toContain('The connection is authenticated. Package permissions are a separate check.');
  expect(texts().filter(text => text === 'Unverified')).toHaveLength(4);
  expect(texts().some(text => text.includes('Pending'))).toBe(false);
  expect(line('precheck-a')).toBe('#94a3b8');
  expect(line('precheck-b')).toBe('#94a3b8');
  expect(line('authenticated-link')).toBe('#4ade80');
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
  expect(texts()).toContain('a · Front Actr');
  expect(texts()).toContain('Authenticated connection');
  expect(texts()).toContain('Discovered by type');
  expect(texts()).toContain('worker-one');
  expect(texts()).toContain('worker-two');
  expect(texts()).not.toContain('Verifier application assurance');
  await act(async () => finish?.());
  expect(texts()).toContain('1/3 packages covered · 1/4 instances with signed conclusions');
  expect(texts()).toContain('Verifier application assurance');
  expect(texts()).toContain('Members unconfirmed');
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
  expect(texts()).not.toContain('Package precheck passed (Host unverified)');
  expect(texts()).toContain('Permission precheck failed');
});

test('expiry retracts color and closes open node details', async () => {
  jest.useFakeTimers();
  await show(async scope => review(scope, 'PRECHECK_GREEN', 1_000));
  await press('First app');
  await press('Details');
  expect(texts()).toContain('Actr assurance');
  await act(async () => {
    jest.advanceTimersByTime(1_000);
  });
  expect(texts()).not.toContain('Package precheck passed (Host unverified)');
  expect(texts()).not.toContain('Actr assurance');
  expect(texts()).toContain('The signed conclusion has expired');
});

test('signed findings stay visible after raw evidence is denied', async () => {
  detail = async () => {
    throw Object.assign(new Error('Denied'), { code: 'PERMISSION_DENIED' });
  };
  await show(async scope => review(scope, 'PRECHECK_RED'));
  await press('First app');
  await press('Details');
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
  await press('Details');
  expect(texts()).toContain('Actr assurance');
  await act(async () => {
    jest.advanceTimersByTime(10_000);
  });
  expect(queryCount).toBe(2);
  expect(texts()).not.toContain('Package precheck passed (Host unverified)');
  expect(texts()).not.toContain('Actr assurance');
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
  expect(texts()).toContain('Package precheck passed (Host unverified)');
  expect(texts()).toContain('Verified controlled');
  await press('Details');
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
  expect(texts()).toContain('Members unconfirmed');
  expect(texts()).toContain('2/2 packages covered · 2/2 instances with signed conclusions');
  expect(texts()).toContain('Package precheck passed (Host unverified)');

  // Switching to another source tab invalidates the previous coverage.
  await press('Realm Tabs');
  await press('Second app');
  expect(texts()).not.toContain('2/2 packages covered · 2/2 instances with signed conclusions');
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
  expect(texts()).toContain('service → b');
  expect(texts()).toContain('worker → c');
  expect(texts()).toContain('Front → Service Attach');
  expect(texts()).toContain('Discovered by type');
  expect(texts()).toContain('3/3 packages covered · 3/3 instances with signed conclusions');
  expect(texts().filter(text => text === 'Permission precheck failed')).toHaveLength(2);
  await press('View finding · c · worker-one');
  expect(texts()).toContain('Capability may send data outside the Actr system · net.https');
});

test('an undiscovered package stays in the graph and leaves the application pending', async () => {
  downstream = [];
  await show(async scope => graphReview(scope, []));
  await press('First app');
  expect(texts()).toContain('Worker');
  expect(texts()).toContain('No instances discovered');
  expect(texts()).toContain('2/3 packages covered · 2/2 instances with signed conclusions');
  expect(texts()).toContain('Unverified');
  expect(texts().filter(text => text === 'Package precheck passed (Host unverified)')).toHaveLength(2);
});

test('two instances of the same package have distinct IDs and either can color the application', async () => {
  downstream = ['worker-one', 'worker-two', 'worker-two'];
  await show(async scope => graphReview(scope, [['worker-one', 'PRECHECK_GREEN'], ['worker-two', 'PRECHECK_RED']]));
  await press('First app');
  expect(texts()).toContain('worker-one');
  expect(texts().filter(text => text === 'worker-two')).toHaveLength(1);
  expect(texts()).toContain('3/3 packages covered · 4/4 instances with signed conclusions');
  expect(texts().filter(text => text === 'Permission precheck failed')).toHaveLength(2);
  await press('View finding · c · worker-two');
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
  expect(line('precheck-a')).toBe('#4ade80');
  expect(line('precheck-c')).toBe('#f87171');
  expect(line('authenticated-link')).toBe('#4ade80');
  await press('Authenticated connection');
  expect(texts()).toContain('Source · front-app-tab-a');
  expect(texts()).toContain('Target · service-app-tab-a');
  await press('worker → c');
  expect(texts()).toContain('b → c');
  await press('worker-one');
  expect(texts()).toContain('Instance · worker-one');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"kind": "attach"'))).toBe(true);
  await press('Realm Tabs');
  await press('Second app');
  expect(texts()).not.toContain('Source · front-app-tab-a');
  expect(texts()).not.toContain('Instance · worker-one');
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
  expect(texts()).not.toContain('Authenticated connection');
  expect(texts()).toContain('Discovered by type');
  await press('back → a');
  expect(texts()).toContain('b → a');
  await press('b · Primary Service');
  expect(texts()).toContain('Package · b');
  await press('Application precheck');
  expect(texts()).toContain('Overview');
});

test('unconfirmed package membership stays unverified and refresh closes inspection', async () => {
  downstream = ['worker'];
  await show(async scope => {
    const result = graphReview(scope, [['worker', 'PRECHECK_GREEN']]);
    result.rows[2].findings.push({ code: 'UNVERIFIED_PACKAGE_ARTIFACT', result: 'UNKNOWN' });
    return result;
  });
  await press('First app');
  expect(line('precheck-c')).toBe('#94a3b8');
  await press('Authenticated connection');
  await press('Raw JSON');
  await press('Refresh');
  expect(texts()).not.toContain('Hide JSON');
  expect(texts()).not.toContain('Source · front-app-tab-a');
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
  expect(texts()).toContain('Discovering…');
  expect(line('precheck-a')).toBe('#facc15');
  expect(texts()).not.toContain('Authenticated connection');
  await act(async () => finish());
  expect(texts()).toContain('Lookup failed');
  expect(line('precheck-b')).toBe('#94a3b8');
  expect(texts()).toContain('Authenticated connection');
  expect(texts()).toContain('Lookup timed out');
  expect(texts()).toContain('Overview');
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
  expect(texts()).toContain('Verifier not configured');
  expect(texts().some(text => text.includes('connection is authenticated'))).toBe(false);
  expect(line('authenticated-link')).toBeUndefined();
});

test('two packages show a scroll hint only while the graph overflows', async () => {
  await show(async scope => graphReview(scope, []));
  await press('First app');
  const graph = screen!.root.findAllByType('View').find(node => node.props.testID === 'discovery-topology');
  const resize = (width: number) => act(() => graph!.props.onLayout!({ nativeEvent: { layout: { width } } }));
  const hint = () => texts().some(label => label.includes('Scroll horizontally'));
  expect(hint()).toBe(false);
  await resize(589);
  expect(hint()).toBe(true);
  await resize(590);
  expect(hint()).toBe(false);
});

test('precheck, packages and channel retain heading roles', async () => {
  await show(async scope => graphReview(scope, []));
  await press('First app');
  const headings = screen!.root.findAllByType('Text')
    .filter(node => node.props.accessibilityRole === 'header').map(node => node.children.join(''));
  for (const title of ['Application precheck', 'a · Front Actr', 'b · Primary Service', 'Authenticated connection']) {
    expect(headings).toContain(title);
  }
});
