import React from 'react';
import { afterEach, expect, jest, mock, test } from 'bun:test';
import type { DiscoveryProgressEvent } from './ActrDiscoveryPage';
import type {
  AssuranceBridge, AssuranceReview, AssuranceScope, AssuranceStatus,
} from './discovery-assurance';
import type { DiscoverySnapshot } from './discovery-graph';
import zhHans from './locales/zh-Hans/discovery.json';
import zhHant from './locales/zh-Hant/discovery.json';

type TestNode = {
  type: unknown;
  findAll(predicate: (node: TestNode) => boolean): TestNode[];
  children: (string | TestNode)[];
  findAllByType(type: string): TestNode[];
  props: {
    testID?: string;
    accessibilityLabel?: string;
    width?: number;
    height?: number;
    pointerEvents?: string;
    strokeDasharray?: number[];
    accessibilityRole?: string;
    style?: { backgroundColor?: string; left?: number; top?: number };
    onPress?: (event?: { nativeEvent: { locationX: number; locationY: number } }) => void | Promise<void>;
    onLayout?: (event: { nativeEvent: { layout: { width: number; height: number } } }) => void;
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
const defaultDetail: AssuranceBridge['queryActrAssuranceDetail'] = async input => ({
  reviewId: input.reviewId,
  evidence: {
    actrId: input.actrId,
    stateDigestHex: input.expectedStateDigestHex,
    verifierUrl: 'https://example.test',
    expiresAtMs: Date.now() + 30_000,
    workloadProfile: 'keel',
    findings: [],
    requestedCapabilities: [],
    components: [],
  },
});
let detail: AssuranceBridge['queryActrAssuranceDetail'] = defaultDetail;
let queryCount = 0;
let progress: (event: DiscoveryProgressEvent) => void;
let visibility: (state: string) => void;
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
mock.module('react-native-svg', () => ({ default: 'Svg', Path: 'Path' }));
// The macOS renderer process never becomes the active application.
const subscriptions: string[] = [];
const nativeModules: Record<string, unknown> = { RealmService: bridge };
const i18nConstants: { localeIdentifier?: string } = {};
mock.module('react-native', () => ({
  Platform: { OS: 'macos' },
  I18nManager: { getConstants: () => i18nConstants },
  AppState: { currentState: 'unknown', addEventListener: (_: string, listener: typeof visibility) => {
    visibility = listener;
    return { remove() {} };
  } },
  Animated: {
    Value: class {},
    View: 'AnimatedView',
    timing: () => ({}),
    loop: () => ({ start() {}, stop() {} }),
  },
  NativeModules: nativeModules,
  NativeEventEmitter: class {
    addListener(name: string, listener: typeof progress) {
      subscriptions.push(name);
      progress = listener;
      return { remove() {} };
    }
  },
  StyleSheet: { create: <T,>(value: T) => value },
  View: 'View',
  Text: 'Text',
  ScrollView: 'ScrollView',
  Pressable: 'Pressable',
}));
const { discoveredPackages, summarizeDiscovery, topologyLayout, edgeSegments, linksAt } = await import('./discovery-graph');
// Capture the original components before mocking. The page can keep these
// wrappers for its whole lifetime, even when imports are bound only once.
const defaultWires = { ...await import('./DiscoveryWires') };
const windowsWires = await import('./DiscoveryWires.windows');
let activeWires: typeof defaultWires | typeof windowsWires = defaultWires;
mock.module('./DiscoveryWires', () => ({
  EdgeStroke: (props: Parameters<typeof defaultWires.EdgeStroke>[0]) => <activeWires.EdgeStroke {...props} />,
  EdgeOverlay: (props: Parameters<typeof defaultWires.EdgeOverlay>[0]) => <activeWires.EdgeOverlay {...props} />,
}));
const { ActrDiscoveryPage } = await import('./ActrDiscoveryPage');

let screen: TestScreen | undefined;
function texts(node = screen!.root) {
  return node.findAllByType('Text').map(text => text.children.join(''));
}

const line = (id: string) => screen!.root.findAllByType('View')
  .find(node => node.props.testID === id)?.props.style?.backgroundColor;

const red = '#ff837a';
const yellow = '#ffd36c';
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
    subscriptions.length = 0;
    activeWires = defaultWires;
    detail = defaultDetail;
    screen = undefined;
    downstream = undefined;
    delete nativeModules.SettingsManager;
    delete i18nConstants.localeIdentifier;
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
      findings: status === 'UNCONTROLLED'
        ? [{ code: 'POSSIBLE_EGRESS', capabilityId: 'net.https', result: 'UNCONTROLLED' }]
        : [],
    }],
  };
}

test('opening a tab overview preserves on-demand assurance and manual refresh', async () => {
  jest.useFakeTimers();
  queryCount = 0;
  query = async scope => review(scope, queryCount === 1 ? 'PRECHECK_CONTROLLED' : 'UNCONTROLLED', 30_000);
  const listDiscoveryTabs = async () => [{ ...sources[0], initialSource: true }];
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{ ...bridge, listDiscoveryTabs }} />);
  });
  expect(node(front)).toBe(light);
  expect([...new Set(subscriptions)]).toEqual(['realmDiscoveryProgress']);
  await act(async () => { jest.advanceTimersByTime(10_000); });
  expect(queryCount).toBe(1);
  await press('Refresh');
  expect(queryCount).toBe(2);
  expect(node(front)).toBe(red);
});

test('rebinds the graph after a connection change and drops a closed source', async () => {
  let sourcesNow = [sources[0]];
  let progress!: (event: DiscoveryProgressEvent) => void;
  const bindings: string[] = [];
  query = async scope => review(scope, 'PRECHECK_CONTROLLED');
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      ...bridge,
      listDiscoveryTabs: async () => sourcesNow,
      subscribeToProgress: listener => {
        progress = listener;
        return { remove() {} };
      },
      discover: async (...args) => {
        bindings.push(args[2]);
        return bridge.discover(...args);
      },
    }} />);
  });
  await press('First app');
  sourcesNow = [{ ...sources[0], bindingId: 'replacement' }];
  await act(async () => { progress({ sourceChanged: 'app-tab-a' }); });
  expect(bindings).toEqual(['binding-a', 'replacement']);
  sourcesNow = [sources[1]];
  await act(async () => { progress({ sourceChanged: 'app-tab-a' }); });
  expect(texts()).toContain('Choose an application tab');
  expect(texts()).toContain('Second app');
});

test('a deep link opens the target overview only on initial navigation', async () => {
  query = async scope => graphReview(scope, []);
  const listDiscoveryTabs = async () => [sources[0], { ...sources[1], initialSource: true }];
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{ ...bridge, listDiscoveryTabs }} />);
  });
  expect(texts()).toContain('Application details');
  expect(texts()).not.toContain('second@localhost');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"applicationId": "second@localhost"'))).toBe(true);
  await press('Close');
  expect(texts()).not.toContain('Application details');
  await press('Application Tabs');
  expect(texts()).toContain('Choose an application tab');
  await press('Second app');
  expect(texts()).not.toContain('Application details');
});

test('discovery uses application terminology without changing the underlying identifier', async () => {
  await show(async scope => graphReview(scope, []));
  expect(texts()).toContain('Choose an application tab');
  expect(texts()).toContain('first@localhost');
  await press('First app');
  await tap('inspect-app');
  expect(texts()).not.toContain('first@localhost');
  expect(texts().some(label => /\bRealm\b/i.test(label))).toBe(false);
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"applicationId": "first@localhost"'))).toBe(true);
  expect(texts().some(text => text.includes('"realm": "first@localhost"'))).toBe(true);
  await press('Application Tabs');
  expect(texts()).toContain('Choose an application tab');
});

test('the empty discovery page explains how to open an application', async () => {
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{ ...bridge, listDiscoveryTabs: async () => [] }} />);
  });
  expect(texts()).toContain('Open an application in a tab to discover its ACTRs.');
});

test('the picker lists a newly bound app without selecting it or accepting a stale list', async () => {
  queryCount = 0;
  let notify: ((event: DiscoveryProgressEvent) => void) | undefined;
  let finish: (() => void) | undefined;
  let requests = 0;
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      ...bridge,
      subscribeToProgress(listener) { notify = listener; return { remove() { notify = undefined; } }; },
      listDiscoveryTabs: async () => {
        requests += 1;
        if (requests === 1) return [];
        if (requests === 2) return new Promise<typeof sources>(resolve => { finish = () => resolve([]); });
        return sources;
      },
    }} />);
  });
  expect(texts()).toContain('Open an application in a tab to discover its ACTRs.');
  await act(async () => { notify?.({ topologyChanged: 'binding-a' }); });
  await act(async () => { notify?.({ topologyChanged: 'binding-b' }); });
  expect(requests).toBe(3);
  await act(async () => { finish?.(); });
  expect(texts()).toContain('Choose an application tab');
  expect(texts()).toContain('First app');
  expect(texts()).toContain('Second app');
  expect(queryCount).toBe(0);
});

test('an independent macOS renderer can discover an application without a Verifier', async () => {
  await show(async scope => ({
    ...review(scope, 'UNKNOWN'),
    rows: [],
    application: { status: 'UNKNOWN', unavailableCode: 'VERIFIER_NOT_CONFIGURED' },
  }));
  await press('First app');
  expect(appColor()).toBe(yellow);
  expect(node(front)).toBe(yellow);
  expect(node(service)).toBe(yellow);
  expect(texts()).not.toContain('Remote application check');
  await tap('inspect-app');
  expect(texts()).toContain('Privacy verification is not enabled for this app.');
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
        ...review(scope, 'PRECHECK_CONTROLLED'),
        application: { status: 'UNKNOWN', unavailableCode: 'MEMBERS_UNCONFIRMED' },
      }),
    }} />);
  });
  await press('First app');
  expect(node('worker-one')).toBe(yellow);
  expect(node('worker-two')).toBe(yellow);
  expect(texts()).not.toContain('worker-one');
  await tap('edge-a-b');
  expect(texts()).toContain('RPC');
  await act(async () => finish?.());
  await tap('node-worker-two');
  expect(texts()).not.toContain('Discovered by type');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"discovery": "Discovered by type"'))).toBe(true);
  await tap('inspect-app');
  expect(texts().some(text => text.includes('packages covered'))).toBe(false);
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"coveredPackages": 1') && text.includes('"totalPackages": 3')
    && text.includes('"currentConclusions": 1') && text.includes('"totalInstances": 4'))).toBe(true);
  expect(texts().some(text => text.includes('"unavailableCode": "MEMBERS_UNCONFIRMED"'))).toBe(true);
});

test('a late round from another source cannot color the current nodes', async () => {
  let resolveOld!: () => void;
  await show(scope => {
    if (scope.sourceTabId === 'app-tab-a') {
      return new Promise(resolve => {
        resolveOld = () => resolve(review(scope, 'PRECHECK_CONTROLLED'));
      });
    }
    return Promise.resolve(review(scope, 'UNCONTROLLED'));
  });
  await press('First app');
  await press('Application Tabs');
  await press('Second app');
  await act(async () => resolveOld());
  expect(node('front-app-tab-b')).toBe(red);
  await tap('node-front-app-tab-b');
  expect(texts().filter(label => label === 'Uncontrolled')).toHaveLength(2);
});

test('expiry retracts color and closes open node details', async () => {
  jest.useFakeTimers();
  await show(async scope => review(scope, 'PRECHECK_CONTROLLED', 1_000));
  await press('First app');
  await tap('node-' + front);
  expect(texts()).toContain('Actr details');
  await act(async () => {
    jest.advanceTimersByTime(1_000);
  });
  expect(line('detail-status')).toBeUndefined();
  expect(texts()).not.toContain('Actr details');
  expect(node(front)).toBe(yellow);
  await tap('node-' + front);
  expect(texts()).toContain('This privacy check has expired. Refresh to verify again.');
});

test('each node expires at its own signed deadline without another request', async () => {
  jest.useFakeTimers();
  await show(async scope => {
    const result = graphReview(scope, []);
    result.rows[0].validUntilMs = Date.now() + 32_000;
    result.rows[1].validUntilMs = Date.now() + 75_000;
    return result;
  });
  await press('First app');
  await act(async () => { jest.advanceTimersByTime(32_000); });
  expect(node(front)).toBe(yellow);
  expect(node(service)).toBe(light);
  expect(appColor()).toBe(yellow);
  await act(async () => { jest.advanceTimersByTime(43_000); });
  expect(node(service)).toBe(yellow);
  expect(queryCount).toBe(1);
});

test('signed findings stay visible after raw evidence is denied', async () => {
  detail = async () => {
    throw Object.assign(new Error('Denied'), { code: 'PERMISSION_DENIED' });
  };
  await show(async scope => review(scope, 'UNCONTROLLED'));
  await press('First app');
  await tap('node-' + front);
  expect(texts()).not.toContain('Show evidence');
  await press('Raw JSON');
  expect(texts()).toContain('• Can send your data to external websites or online services');
  expect(texts()).toContain('net.https');
  expect(texts()).toContain('You do not have permission to view detailed verification data.');
  expect(texts().some(text => text.includes(`"actrId": "${front}"`))).toBe(true);
});

test('a Service change invalidates colors and details and requests a fresh graph', async () => {
  jest.useFakeTimers();
  await show(async scope => {
    if (queryCount === 1) return review(scope, 'PRECHECK_CONTROLLED', 20_000);
    throw Object.assign(new Error('Reconnected'), { code: 'discovery_service_changed' });
  });
  await press('First app');
  await tap('node-' + front);
  expect(texts()).toContain('Actr details');
  await act(async () => progress({ sourceChanged: 'app-tab-a' }));
  await act(async () => { jest.advanceTimersByTime(60_000); });
  expect(queryCount).toBe(2);
  expect(line('detail-status')).toBeUndefined();
  expect(texts()).not.toContain('Actr details');
  expect(appColor()).toBe(yellow);
  await tap('inspect-app');
  expect(texts()).toContain('The app connection has changed. Refresh to view the latest status.');
});

test('distinguishes Controlled from Precheck Controlled and explains missing Host evidence', async () => {
  await show(async scope => {
    const validUntilMs = Date.now() + 5_000;
    return {
      source: scope,
      reviewId: 'review-' + scope.discoveryId,
      application: { status: 'PRECHECK_CONTROLLED', validUntilMs },
      rows: [
        {
          actrId: 'front-' + scope.sourceTabId,
          status: 'PRECHECK_CONTROLLED',
          validUntilMs,
          stateDigestHex: 'front-digest',
          findings: [{ code: 'UNVERIFIED_HOST_EVIDENCE', result: 'PRECHECK_CONTROLLED' }],
        },
        {
          actrId: 'service-' + scope.sourceTabId,
          status: 'CONTROLLED',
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
  expect(texts()).toContain('No permissions were found to send or save your data outside this app, but the device or server running it has not been independently verified.');
  await tap('node-' + service);
  expect(texts()).toContain('No permissions were found to send or save your data outside this app, and the device or server running it has been independently verified.');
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
      application: { status: 'UNKNOWN', unavailableCode: 'MEMBERS_UNCONFIRMED', validUntilMs: null },
      rows: [
        {
          actrId: 'front-' + scope.sourceTabId,
          status: 'CONTROLLED',
          validUntilMs,
          stateDigestHex: 'front-digest',
          findings: [],
        },
        {
          actrId: 'service-' + scope.sourceTabId,
          status: 'PRECHECK_CONTROLLED',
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
  expect(texts().filter(label => label === 'Precheck Controlled')).toHaveLength(2);
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"coveredPackages": 2') && text.includes('"totalPackages": 2'))).toBe(true);
  expect(texts().some(text => text.includes('"unavailableCode": "MEMBERS_UNCONFIRMED"'))).toBe(true);

  // Switching to another source tab invalidates the previous coverage.
  await press('Application Tabs');
  await press('Second app');
  expect(texts().some(text => text.includes('"coveredPackages": 2'))).toBe(false);
  expect(appColor()).toBe(yellow);
  await tap('inspect-app');
  expect(texts()).toContain('The app connection has changed. Refresh to view the latest status.');
});

function graphReview(scope: AssuranceScope, nodes: [string, AssuranceStatus][]): AssuranceReview {
  const result = review(scope, 'PRECHECK_CONTROLLED');
  return {
    ...result,
    application: { status: 'UNKNOWN', unavailableCode: 'MEMBERS_UNCONFIRMED' },
    rows: [
      ['front-' + scope.sourceTabId, 'PRECHECK_CONTROLLED'],
      ['service-' + scope.sourceTabId, 'PRECHECK_CONTROLLED'],
      ...nodes,
    ].map(([actrId, status]) => ({
      actrId,
      status: status as AssuranceStatus,
      stateDigestHex: 'digest-' + actrId,
      validUntilMs: Date.now() + 5_000,
      findings: status === 'UNCONTROLLED'
        ? [{ code: 'POSSIBLE_EGRESS', capabilityId: 'net.https', result: 'UNCONTROLLED' }]
        : [],
    })),
  };
}

test('a bound downstream instance survives off → on → off without promoting missing evidence', async () => {
  downstream = ['bound-worker'];
  let notify: ((event: DiscoveryProgressEvent) => void) | undefined;
  let enabled = false;
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      ...bridge,
      subscribeToProgress(listener) { notify = listener; return { remove() { notify = undefined; } }; },
      discover: async (...args) => {
        const snapshot = await bridge.discover(...args);
        snapshot.instances.find(row => row.actrType === 'Worker')!.managedBinding = true;
        snapshot.activeEdges = [['Front', 'Echo']];
        if (enabled) snapshot.activeEdges.push(['Echo', 'Worker']);
        return snapshot;
      },
      getApplicationAssurance: async scope => graphReview(scope, []),
    }} />);
  });
  await press('First app');
  expect(appColor()).toBe(light);
  expect(node('bound-worker')).toBe(yellow);
  enabled = true;
  await act(async () => { notify?.({ topologyChanged: 'binding-a' }); });
  expect(appColor()).toBe(yellow);
  expect(node('bound-worker')).toBe(yellow);
  await tap('node-bound-worker');
  expect(texts()).not.toContain('Managed deployment binding');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"discovery": "Managed deployment binding"'))).toBe(true);
  enabled = false;
  await act(async () => { notify?.({ topologyChanged: 'binding-a' }); });
  expect(appColor()).toBe(light);
  expect(node('bound-worker')).toBe(yellow);
  await tap('inspect-app');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"coveredPackages": 2') && text.includes('"totalPackages": 2')
    && text.includes('"currentConclusions": 2') && text.includes('"totalInstances": 2'))).toBe(true);
});

test('topology refresh keeps both inactive replicas inspectable and excludes them from status', async () => {
  downstream = ['worker-one', 'worker-two'];
  let notify: ((event: DiscoveryProgressEvent) => void) | undefined;
  let rounds = 0;
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      ...bridge,
      subscribeToProgress(listener) { notify = listener; return { remove() { notify = undefined; } }; },
      discover: async (...args) => {
        const snapshot = await bridge.discover(...args);
        for (const p of snapshot.packages) p.actrType = 'example.com/' + p.actrType + '@2.0.0';
        for (const row of snapshot.instances) row.actrType = 'example.com/' + row.actrType + '@2.0.0';
        snapshot.activeEdges = [['example.com/Front', 'example.com/Echo']];
        if (++rounds === 1) snapshot.activeEdges.push(['example.com/Echo', 'example.com/Worker']);
        return snapshot;
      },
      getApplicationAssurance: async scope => graphReview(scope, [
        ['worker-one', 'UNCONTROLLED'], ['worker-two', 'PRECHECK_CONTROLLED'],
      ]),
    }} />);
  });
  await press('First app');
  expect(appColor()).toBe(red);
  await act(async () => { notify?.({ topologyChanged: 'binding-b' }); });
  expect(rounds).toBe(1);
  await act(async () => { notify?.({ topologyChanged: 'binding-a' }); });
  expect(rounds).toBe(2);
  expect(appColor()).toBe(light);
  expect(node('worker-one')).toBe(red);
  expect(node('worker-two')).toBe(light);
  expect(texts()).toContain('Worker · 1');
  expect(texts()).toContain('Worker · 2');
  expect(texts().some(text => text.startsWith('Inactive ·'))).toBe(false);
  for (const id of ['node-worker-one', 'node-worker-two']) {
    const card = button(id);
    const rawStyle = card?.props.style as unknown;
    const styles = (Array.isArray(rawStyle) ? rawStyle : [rawStyle]) as ({ opacity?: number } | false | undefined)[];
    expect(styles.some(entry => Boolean(entry && entry.opacity === 0.45))).toBe(true);
    expect(card?.props.accessibilityLabel).toContain('Inactive');
  }
  expect(button('edge-b-c-0-1')).toBeDefined();
  await tap('edge-b-c');
  expect(texts()).toContain('Inactive');
  await tap('inspect-app');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"coveredPackages": 2') && text.includes('"totalPackages": 2')
    && text.includes('"currentConclusions": 2') && text.includes('"totalInstances": 2'))).toBe(true);
});

test('a red transitive node colors the application and links to its signed finding', async () => {
  downstream = ['worker-one'];
  await show(async scope => graphReview(scope, [['worker-one', 'UNCONTROLLED']]));
  await press('First app');
  expect(appColor()).toBe(red);
  expect(node('worker-one')).toBe(red);
  await tap('inspect-app');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"coveredPackages": 3') && text.includes('"totalPackages": 3')
    && text.includes('"currentConclusions": 3') && text.includes('"totalInstances": 3'))).toBe(true);
  await tap('node-worker-one');
  expect(texts()).toContain('• Can send your data to external websites or online services');
  expect(texts()).toContain('net.https');
});

test('only bound instances affect the graph and verdict even if an unrelated replica has a red row', async () => {
  downstream = ['search-a'];
  await show(async scope => graphReview(scope, [['search-a', 'PRECHECK_CONTROLLED'], ['search-b', 'UNCONTROLLED']]));
  await press('First app');
  expect(node('search-a')).toBe(light);
  expect(button('node-search-b')).toBeUndefined();
  expect(appColor()).toBe(light);
});

test('a missing active binding hides its node and edge and cannot be covered by a green replica', async () => {
  downstream = [];
  await show(async scope => graphReview(scope, [['search-b', 'PRECHECK_CONTROLLED']]));
  await press('First app');
  expect(appColor()).toBe(yellow);
  expect(button('node-search-b')).toBeUndefined();
  expect(button('node-missing-c')).toBeUndefined();
  expect(button('edge-b-c')).toBeUndefined();
  await tap('inspect-app');
  expect(texts().filter(label => label === 'Unknown').length).toBeGreaterThan(1);
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"coveredPackages": 2') && text.includes('"totalPackages": 3')
    && text.includes('"currentConclusions": 2') && text.includes('"totalInstances": 2'))).toBe(true);
  expect(node(front)).toBe(light);
  expect(node(service)).toBe(light);
});

test('a confirmed red Front still takes precedence over a missing active binding', async () => {
  downstream = [];
  await show(async scope => {
    const result = graphReview(scope, []);
    result.rows[0].status = 'UNCONTROLLED';
    return result;
  });
  await press('First app');
  expect(appColor()).toBe(red);
});

test('two instances of the same package have distinct IDs and either can color the application', async () => {
  downstream = ['worker-one', 'worker-two', 'worker-two'];
  await show(async scope => graphReview(scope, [['worker-one', 'PRECHECK_CONTROLLED'], ['worker-two', 'UNCONTROLLED']]));
  await press('First app');
  expect(node('worker-one')).toBe(light);
  expect(node('worker-two')).toBe(red);
  expect(texts()).toContain('Worker · 1');
  expect(texts()).toContain('Worker · 2');
  expect(appColor()).toBe(red);
  await tap('inspect-app');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"coveredPackages": 3') && text.includes('"totalPackages": 3')
    && text.includes('"currentConclusions": 4') && text.includes('"totalInstances": 4'))).toBe(true);
  await tap('node-worker-two');
  expect(texts()).not.toContain('worker-two');
  expect(texts()).toContain('• Can send your data to external websites or online services');
  expect(texts()).toContain('net.https');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"actrId": "worker-two"'))).toBe(true);
});

test('a red unpinned candidate, expired claim, or limited lookup cannot count as complete', async () => {
  downstream = ['worker-one'];
  const scope = { tabId: 'system', sourceTabId: 'app-tab-a', sourceBindingId: 'binding-a', discoveryId: 'discovery-1' };
  const snapshot = await bridge.discover('system', 'app-tab-a', 'binding-a', 1);
  const packages = discoveredPackages(snapshot);
  const result = graphReview(scope, [['worker-one', 'UNCONTROLLED']]);
  const now = Date.now();
  expect(summarizeDiscovery(packages, result.rows, now).health.status).toBe('UNCONTROLLED');
  result.rows[2].findings.push({ code: 'UNVERIFIED_PACKAGE_ARTIFACT', result: 'UNKNOWN' });
  expect(summarizeDiscovery(packages, result.rows, now).health.status).toBe('UNKNOWN');
  result.rows[2].findings.length = 0;
  result.rows[2].status = 'PRECHECK_CONTROLLED';
  expect(summarizeDiscovery(packages, result.rows, now).health.status).toBe('PRECHECK_CONTROLLED');
  snapshot.instances[2].limitReached = true;
  expect(summarizeDiscovery(discoveredPackages(snapshot), result.rows, now).health.status).toBe('UNKNOWN');
  snapshot.instances[2].limitReached = false;
  expect(summarizeDiscovery(packages, result.rows, now + 5_000).health.status).toBe('UNKNOWN');
});

test('precheck and connection have independent colors and inspectable targets', async () => {
  downstream = ['worker-one'];
  await show(async scope => graphReview(scope, [['worker-one', 'UNCONTROLLED']]));
  await press('First app');
  expect(node(front)).toBe(light);
  expect(node('worker-one')).toBe(red);
  await tap('edge-a-b');
  expect(texts()).toContain(front);
  expect(texts()).toContain(service);
  expect(texts()).toContain('Attach');
  await tap('edge-b-c');
  expect(texts()).toContain('b → c');
  expect(texts()).toContain('Included in the app configuration. No live connection has been confirmed.');
  await tap('node-worker-one');
  expect(texts()).not.toContain('worker-one');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"actrId": "worker-one"'))).toBe(true);
  expect(texts().some(text => text.includes('"kind": "attach"'))).toBe(true);
  await press('Application Tabs');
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
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"discovery": "Discovered by type"'))).toBe(true);
  await tap('edge-b-a');
  expect(texts()).toContain('b → a');
  expect(texts()).toContain('back');
  expect(texts()).not.toContain('Authenticated channel');
  await tap('node-candidate');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"role": "Primary Service"'))).toBe(true);
  await tap('inspect-app');
  expect(texts()).toContain('Application details');
});

test('unconfirmed package membership stays unknown and refresh closes inspection', async () => {
  downstream = ['worker'];
  await show(async scope => {
    const result = graphReview(scope, [['worker', 'PRECHECK_CONTROLLED']]);
    result.rows[2].findings.push({ code: 'UNVERIFIED_PACKAGE_ARTIFACT', result: 'UNKNOWN' });
    return result;
  });
  await press('First app');
  expect(node('worker')).toBe(yellow);
  expect(appColor()).toBe(yellow);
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
  expect(node('missing-a')).toBe(yellow);
  await tap('node-missing-a');
  expect(texts()).toContain('Searching for running instances…');
  await act(async () => finish());
  expect(appColor()).toBe(yellow);
  await tap('node-' + service);
  expect(texts()).toContain('Lookup timed out');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"discovery": "Authenticated endpoint"'))).toBe(true);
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
  expect(appColor()).toBe(yellow);
  await tap('inspect-app');
  expect(texts()).toContain('Privacy verification is not enabled for this app.');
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
  expect(texts()).toContain('provider.example/first@42');
  expect(texts()).toContain('Raw JSON');
  expect(texts()).not.toContain('first@localhost');
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"applicationId": "first@localhost"'))).toBe(true);
  expect(texts().some(text => text.includes('"provider": "provider.example"'))).toBe(true);
  expect(texts().some(text => text.includes('"profileSequence": "42"'))).toBe(true);
  await press('Close');
  expect(texts()).not.toContain('Application details');
  await press('−');
  await press('Fit');
  await press('+');
  expect(appColor()).toBe(light);
});

test('the legend and accessible names follow the four protocol results', async () => {
  await show(async scope => graphReview(scope, []));
  await press('First app');
  const keys = screen!.root.findAllByType('View').filter(view => view.props.testID?.startsWith('key-'));
  expect(keys.map(({ props }) => [props.testID, props.accessibilityLabel, props.style?.backgroundColor])).toEqual([
    ['key-CONTROLLED', 'Controlled', deep],
    ['key-PRECHECK_CONTROLLED', 'Precheck Controlled', light],
    ['key-UNKNOWN', 'Unknown', yellow],
    ['key-UNCONTROLLED', 'Uncontrolled', red],
  ]);
  for (const key of keys) expect(texts()).toContain(key.props.accessibilityLabel!);
});

test('signed unknown findings keep their reason and cannot mask an uncontrolled node', async () => {
  downstream = ['worker'];
  let risk = false;
  await show(async scope => {
    const result = graphReview(scope, [['worker', risk ? 'UNCONTROLLED' : 'PRECHECK_CONTROLLED']]);
    result.rows[0].status = 'UNKNOWN';
    result.rows[0].findings.push({ code: 'UNCLASSIFIED_CAPABILITY', result: 'UNKNOWN' });
    return result;
  });
  await press('First app');
  expect(node(front)).toBe(yellow);
  expect(appColor()).toBe(yellow);
  await tap('node-' + front);
  expect(texts()).toContain('Requests an unrecognized permission whose privacy impact cannot be verified');
  expect(texts()).not.toContain('Application membership is not confirmed remotely; status above is summarized from verified components.');
  await press('Close');
  risk = true;
  await press('Refresh');
  expect(appColor()).toBe(red);
});

test('an unsupported bridge status cannot produce a controlled summary', async () => {
  await show(async scope => {
    const result = graphReview(scope, []);
    result.rows[0].status = 'UNRECOGNIZED' as AssuranceStatus;
    return result;
  });
  await press('First app');
  expect(node(front)).toBe(yellow);
  expect(appColor()).toBe(yellow);
  await tap('node-' + front);
  expect(texts()).toContain('The authenticity of this privacy check result could not be verified.');
});

test('native conclusions are yellow, while all verified nodes give a dark green summary', async () => {
  let native = true;
  await show(async scope => {
    const result = graphReview(scope, []);
    result.rows[0].status = 'CONTROLLED';
    result.rows[1].status = native ? 'UNKNOWN' : 'CONTROLLED';
    if (native) result.rows[1].findings.push({ code: 'NATIVE_RUNTIME', result: 'UNKNOWN' });
    return result;
  });
  await press('First app');
  expect(node(service)).toBe(yellow);
  expect(appColor()).toBe(yellow);
  await tap('node-' + service);
  expect(texts()).toContain('Runs directly on the device or server without verifiable privacy isolation.');
  await press('Close');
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
  snapshot.instances.push(
    { actrType: 'Leaf', actrIds: ['leaf'], limitReached: false },
    { actrType: 'Cache', actrIds: ['cache'], limitReached: false },
  );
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
  const rawButton = screen!.root.findAllByType('Pressable').find(n => texts(n).includes('Raw JSON'));
  await act(() => { void rawButton!.props.onPress!(); });
  expect(calls).toBe(1);
  await tap('node-' + service);
  await act(async () => resolve());
  expect(texts().some(text => text.includes('keel'))).toBe(false);
  expect(texts()).not.toContain(service);
  const serviceRaw = screen!.root.findAllByType('Pressable').find(n => texts(n).includes('Raw JSON'));
  await act(() => { void serviceRaw!.props.onPress!(); });
  expect(texts().some(text => text.includes(`"actrId": "${service}"`))).toBe(true);
  expect(texts().some(text => text.includes('"evidence"'))).toBe(false);
});

test('a shared type never duplicates an ActrId or replaces its connected package', async () => {
  const snapshot = await bridge.discover('system', 'app-tab-a', 'binding-a', 1);
  snapshot.packages[1].actrType = 'Front';
  snapshot.instances = [{ actrType: 'Front', actrIds: [front, service, 'third'], limitReached: false }];
  const items = discoveredPackages(snapshot);
  expect(items.flatMap(item => item.instances.map(i => i.id))).toEqual([front, service]);
  const summary = summarizeDiscovery(items, [], Date.now());
  expect(summary.shared).toEqual([{ references: ['a', 'b'], ids: ['third'] }]);
  expect(summary.totalInstances).toBe(3);
  expect(items[1].instances[0]).toEqual({ id: service, connected: true });
});

async function showSnapshot(snapshot: DiscoverySnapshot, rows: [string, AssuranceStatus][] = []) {
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      ...bridge, discover: async () => snapshot,
      getApplicationAssurance: async scope => graphReview(scope, rows),
    }} />);
  });
  await press('First app');
}

test('two downstream references share a lookup without claiming candidates in profile order', async () => {
  downstream = ['worker1', 'worker2', 'worker1'];
  const snapshot = await bridge.discover('system', 'app-tab-a', 'binding-a', 1);
  snapshot.packages.push({ ...snapshot.packages[2], reference: 'other' });
  snapshot.packages[1].dependencies.push({ alias: 'other', targetPackage: 'other' });
  const rows: [string, AssuranceStatus][] = [['worker1', 'PRECHECK_CONTROLLED'], ['worker2', 'PRECHECK_CONTROLLED']];
  const review = graphReview({ tabId: 'system', sourceTabId: 'app-tab-a', sourceBindingId: 'binding-a', discoveryId: '1' }, rows);
  for (const packages of [snapshot.packages, [...snapshot.packages].reverse()]) {
    const items = discoveredPackages({ ...snapshot, packages });
    const summary = summarizeDiscovery(items, review.rows, Date.now());
    expect(summary.totalInstances).toBe(4);
    expect(summary.currentConclusions).toBe(4);
    expect(summary.coveredPackages).toBe(2);
    expect(summary.health.status).toBe('UNKNOWN');
    expect(summary.shared).toEqual([{ references: ['c', 'other'], ids: ['worker1', 'worker2'] }]);
    for (const item of items.slice(2)) {
      expect(item.shared).toBe(summary.shared[0]);
      expect(item.instances).toHaveLength(0);
    }
  }
  await showSnapshot(snapshot, rows);
  expect(appColor()).toBe(yellow);
  expect(screen!.root.findAllByType('Pressable').filter(n => n.props.testID === 'node-worker1')).toHaveLength(1);
  for (const reference of ['c', 'other']) {
    expect(button('node-missing-' + reference)).toBeUndefined();
  }
  await tap('node-worker1');
  expect(texts()).toContain('c, other');
});

async function layeredSnapshot(width: number, replicas: number) {
  const snapshot = await bridge.discover('system', 'app-tab-a', 'binding-a', 1);
  const names = (prefix: string) => Array.from({ length: width }, (_, i) => prefix + i);
  const deps = (prefix: string) => names(prefix).map(alias => ({ alias, targetPackage: alias }));
  snapshot.packages[1].dependencies = deps('P');
  for (const reference of [...names('P'), ...names('W')]) {
    snapshot.packages.push({ reference, actrType: reference, dependencies: reference.startsWith('P') ? deps('W') : [] });
    snapshot.instances.push({ actrType: reference, limitReached: false,
      actrIds: Array.from({ length: replicas }, (_, i) => reference + '-' + i) });
  }
  return snapshot;
}

test('Windows paints the overlay after both hit areas without drawing native borders', async () => {
  activeWires = windowsWires;
  await showSnapshot(await bridge.discover('system', 'app-tab-a', 'binding-a', 1));
  const layers = screen!.root.findAll(n => n.type === 'Svg' ||
    (n.type === 'Pressable' && n.props.accessibilityLabel === 'Authenticated connection'));
  expect(layers.map(n => n.type)).toEqual(['Pressable', 'Pressable', 'Svg', 'Svg']);
  for (const hit of layers.slice(0, 2)) {
    const strokes = hit.findAll(n => n.type === windowsWires.EdgeStroke);
    expect(strokes).toHaveLength(1);
    expect(strokes[0].children).toHaveLength(0);
  }
  expect(layers[2].findAllByType('Path')[0].props).toMatchObject({ fill: 'none' });
  await tap('edge-a-b');
  expect(texts()).toContain('Attach');
});

test('the default renderer keeps native borders, arrows and both hit areas', async () => {
  await showSnapshot(await bridge.discover('system', 'app-tab-a', 'binding-a', 1));
  expect(screen!.root.findAllByType('Svg')).toHaveLength(0);
  expect(button('edge-a-b')!.findAllByType('View')).toHaveLength(2);
  const hits = screen!.root.findAllByType('Pressable').filter(n =>
    n.props.accessibilityLabel === 'Authenticated connection');
  expect(hits).toHaveLength(2);
  const arrows = screen!.root.findAllByType('View').flatMap(({ props: { style } }) =>
    Array.isArray(style) && style[0]?.borderTopWidth === 7 ? [style[1]] : []);
  expect(arrows).toEqual([{ left: 96, top: 165 }]);
  await tap('edge-a-b');
  expect(texts()).toContain('Attach');
});

async function drawWindows(snapshot: DiscoverySnapshot, zoom: number) {
  const graph = topologyLayout(discoveredPackages(snapshot), snapshot.connection);
  const segments = edgeSegments(graph.paths, zoom);
  await act(() => { screen = create(<windowsWires.EdgeOverlay segments={segments} />); });
  return screen!.root.findAllByType('Svg');
}

test('the default renderer draws solid native borders for connected and declared edges', async () => {
  downstream = ['worker'];
  await showSnapshot(await bridge.discover('system', 'app-tab-a', 'binding-a', 1));
  const strokes = screen!.root.findAll(n => n.type === defaultWires.EdgeStroke);
  expect(strokes.length).toBeGreaterThanOrEqual(2);
  for (const stroke of strokes) {
    const [, inner] = stroke.findAllByType('View');
    const borderStyles = Array.isArray(inner.props.style) ? inner.props.style : [inner.props.style];
    expect(borderStyles.find((entry: { borderStyle?: string } | undefined) => entry?.borderStyle)).toMatchObject({ borderStyle: 'solid' });
  }
  await tap('edge-b-c');
  expect(texts()).toContain('Included in the app configuration. No live connection has been confirmed.');
});

test('Windows joins aligned strokes and draws one centered arrow per target', async () => {
  downstream = ['worker'];
  const snapshot = await bridge.discover('system', 'app-tab-a', 'binding-a', 1);
  const surfaces = await drawWindows(snapshot, 0.8);
  expect(surfaces).toHaveLength(4);
  const strokes = surfaces.filter(n => n.props.width === 2);
  expect(strokes).toHaveLength(2);
  expect(strokes.map(n => n.findAllByType('Path')[0].props.strokeDasharray)).toEqual([undefined, undefined]);
  const arrows = surfaces.filter(n => n.props.width === 12);
  expect(arrows).toHaveLength(2);
  expect(arrows[0].props.style).toMatchObject({ left: 101 * 0.8 - 6, top: 172 * 0.8 - 9 });
  expect(arrows[0].findAllByType('Path')[0].props).toMatchObject({ d: 'M6 9 L0 0 H12 Z', fill: '#95a8c7' });
});

test('Windows bounds native surfaces and shares overlapping wires on a large graph', async () => {
  const surfaces = await drawWindows(await layeredSnapshot(10, 32), 1.8);
  expect(surfaces.length).toBeLessThan(320);
  expect(surfaces.filter(n => n.props.width === 12 && n.props.height === 9)).toHaveLength(21);
  for (const { props } of surfaces) {
    expect(Math.max(props.width!, props.height!)).toBeLessThanOrEqual(1024);
    expect(props.pointerEvents).toBe('none');
  }
  const horizontal = surfaces.filter(n => n.props.height === 2);
  // The ten groups in each row span nine gaps between group centers.
  const span = 9 * (32 * (186 + 16) + 24) * 1.8;
  const rows = new Set(horizontal.map(n => n.props.style!.top));
  expect(rows.size).toBe(2);
  for (const top of rows) {
    const row = horizontal.filter(n => n.props.style!.top === top);
    expect(row.reduce((sum, n) => sum + n.props.width!, 0)).toBe(Math.ceil(span));
    for (const [index, tile] of row.entries()) {
      expect(tile.props.style!.left).toBeCloseTo(row[0].props.style!.left! + index * 1024);
    }
  }
});

test('long solid segments have bounded drawing cost on a 10 by 10 graph with 32 replicas per package', async () => {
  const snapshot = await layeredSnapshot(10, 32);
  const graph = topologyLayout(discoveredPackages(snapshot), snapshot.connection);
  expect(graph.paths).toHaveLength(111);
  const segments = edgeSegments(graph.paths, 0.65);
  expect(segments.some(s => s.rect.width > 30_000)).toBe(true);
  await showSnapshot(snapshot);
  const canvas = screen!.root.findAllByType('View').find(n => n.props.testID === 'discovery-topology')!;
  await act(() => canvas.props.onLayout!({ nativeEvent: { layout: { width: 960, height: 720 } } }));
  const strokes = screen!.root.findAllByType('View').length;
  // Two stroke views per segment, one arrow per path, plus cards, groups and controls.
  expect(strokes).toBeLessThanOrEqual(2 * segments.length + graph.paths.length + 642 + 64);
});

test('overlapping hit rectangles expose every dependency, including a fully occluded edge', async () => {
  const snapshot = await layeredSnapshot(2, 1);
  const graph = topologyLayout(discoveredPackages(snapshot), snapshot.connection);
  for (const zoom of [0.65, 1, 1.8]) {
    const segments = edgeSegments(graph.paths, zoom);
    for (const { link, rect } of segments.filter(s => s.last && s.link.source.startsWith('P'))) {
      const hits = linksAt(segments, { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 });
      expect(hits).toHaveLength(2);
      expect(hits).toContainEqual({ kind: 'Link', source: link.source, target: link.target });
    }
  }
  await showSnapshot(snapshot);
  const segments = edgeSegments(graph.paths, 1);
  const obscured = segments.find(s => s.last && s.link.source === 'P0' && s.link.target === 'W0')!;
  const x = obscured.rect.left + 10, y = obscured.rect.top + 19;
  // Simulate native z-order: dispatch to the last rectangle covering the pointer.
  const top = [...segments].reverse().find(({ rect }) => x >= rect.left && x <= rect.left + rect.width
    && y >= rect.top && y <= rect.top + rect.height)!;
  expect(top.link.source).toBe('P1');
  const onPress = button('edge-' + top.link.source + '-' + top.link.target)!.props.onPress!;
  await act(() => { onPress({ nativeEvent: { locationX: x - top.rect.left, locationY: y - top.rect.top } }); });
  expect(texts()).toContain('Choose a connection');
  await press('P0 → W0');
  expect(texts()).toContain('P0 → W0');
  expect(texts()).not.toContain('Choose a connection');
});

test('an open dependency inspector follows authentication during discovery', async () => {
  let publish!: (event: DiscoveryProgressEvent) => void;
  let finish!: () => void;
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      ...bridge, subscribeToProgress: listener => { publish = listener; return { remove() {} }; },
      discover: async (...args) => {
        const snapshot = await bridge.discover(...args);
        publish({ requestId: args[3], update: { kind: 'profile', snapshot: {
          ...snapshot, discoveryId: undefined, connection: undefined, instances: [],
        } } });
        await new Promise<void>(resolve => { finish = resolve; });
        return snapshot;
      },
      getApplicationAssurance: async scope => graphReview(scope, []),
    }} />);
  });
  await press('First app');
  await tap('edge-a-b');
  expect(texts().some(text => text.includes('No live connection'))).toBe(true);
  await act(async () => finish());
  expect(texts()).toContain('Attach');
  expect(texts()).toContain(front);
  expect(texts()).toContain(service);
  expect(texts().some(text => text.includes('No live connection'))).toBe(false);
});

function signedReview(scope: AssuranceScope) {
  return { ...review(scope, 'PRECHECK_CONTROLLED', 40_000), reviewId: 'round-' + queryCount };
}

const validEvidence: typeof detail = async input => ({
  reviewId: input.reviewId,
  evidence: { actrId: input.actrId, stateDigestHex: input.expectedStateDigestHex,
    verifierUrl: 'https://example.test', expiresAtMs: Date.now() + 30_000,
    workloadProfile: 'keel', findings: [], requestedCapabilities: [], components: [] },
});

test('idle discovery does not poll and evidence expires at its own deadline', async () => {
  jest.useFakeTimers();
  detail = validEvidence;
  await show(async scope => signedReview(scope));
  await press('First app');
  await tap('node-' + front);
  await press('Raw JSON');
  for (const elapsed of [10_000, 15_000]) {
    await act(async () => { jest.advanceTimersByTime(elapsed); });
    expect(queryCount).toBe(1);
    expect(node(front)).toBe(light);
    expect(texts().some(text => text.includes('"workloadProfile": "keel"'))).toBe(true);
  }
  await act(async () => { jest.advanceTimersByTime(5_000); });
  expect(texts().some(text => text.includes('"workloadProfile": "keel"'))).toBe(false);
  expect(texts().some(text => text.includes('"evidence"'))).toBe(false);
});

test('a late evidence response from a prior review cannot replace a newer request', async () => {
  jest.useFakeTimers();
  let release!: () => void;
  detail = async input => {
    if (input.reviewId === 'round-1') await new Promise<void>(resolve => { release = resolve; });
    const result = await validEvidence(input);
    result.evidence.workloadProfile = input.reviewId;
    return result;
  };
  await show(async scope => signedReview(scope));
  await press('First app');
  await tap('node-' + front);
  const first = screen!.root.findAllByType('Pressable').find(n => texts(n).includes('Raw JSON'))!;
  await act(() => { void first.props.onPress!(); });
  await press('Refresh');
  await tap('node-' + front);
  await press('Raw JSON');
  await act(async () => release());
  expect(texts().some(text => text.includes('"workloadProfile": "round-2"'))).toBe(true);
  expect(texts().some(text => text.includes('"workloadProfile": "round-1"'))).toBe(false);
});

test('a changed digest closes the inspector even with unexpired evidence', async () => {
  jest.useFakeTimers();
  detail = validEvidence;
  await show(async scope => {
    const result = signedReview(scope);
    if (queryCount > 1) result.rows[0].stateDigestHex = 'new-state';
    return result;
  });
  await press('First app');
  await tap('node-' + front);
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"workloadProfile": "keel"'))).toBe(true);
  await act(async () => progress({ topologyChanged: 'binding-a' }));
  expect(texts()).not.toContain('Actr details');
  await tap('node-' + front);
  expect(texts()).toContain('Raw JSON');
  expect(texts().some(text => text.includes('"workloadProfile": "keel"'))).toBe(false);
});

test('only the current topology, page re-entry and manual refresh query again', async () => {
  jest.useFakeTimers();
  await show(async scope => signedReview(scope));
  expect(queryCount).toBe(0);
  await press('First app');
  await act(async () => progress({ topologyChanged: 'binding-b' }));
  await act(async () => progress({ sourceChanged: 'app-tab-b' }));
  await act(async () => progress({ reentered: 'other' }));
  expect(queryCount).toBe(1);
  await act(async () => progress({ topologyChanged: 'binding-a' }));
  expect(queryCount).toBe(2);
  await act(async () => progress({ reentered: 'system' }));
  expect(queryCount).toBe(3);
  await press('Refresh');
  expect(queryCount).toBe(4);
  await act(async () => visibility('background'));
  await act(async () => visibility('active'));
  await act(async () => visibility('active'));
  expect(queryCount).toBe(5);
  await act(async () => { jest.advanceTimersByTime(60_000); });
  expect(node(front)).toBe(yellow);
  expect(queryCount).toBe(5);
});

test('a pending evidence request cannot keep an expired conclusion alive', async () => {
  jest.useFakeTimers();
  let release!: () => void;
  detail = async input => {
    await new Promise<void>(resolve => { release = resolve; });
    return validEvidence(input);
  };
  await show(async scope => signedReview(scope));
  await press('First app');
  await tap('node-' + front);
  const button = screen!.root.findAllByType('Pressable').find(n => texts(n).includes('Raw JSON'))!;
  await act(() => { void button.props.onPress!(); });
  await act(async () => { jest.advanceTimersByTime(40_000); });
  expect(node(front)).toBe(yellow);
  expect(texts()).not.toContain('Actr details');
  await act(async () => release());
  expect(texts().some(text => text.includes('keel'))).toBe(false);
  expect(queryCount).toBe(1);
});

test('selection, re-entry and Refresh use the latest binding even when replacement events are lost', async () => {
  let bindingId = 'listed';
  const discovered: string[] = [];
  const reviewed: string[] = [];
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      ...bridge,
      listDiscoveryTabs: async () => [{ ...sources[0], bindingId }],
      discover: async (...args) => {
        discovered.push(args[2]);
        return bridge.discover(...args);
      },
      getApplicationAssurance: async scope => {
        reviewed.push(scope.sourceBindingId);
        return review(scope, scope.sourceBindingId === 'reentered' ? 'UNCONTROLLED' : 'PRECHECK_CONTROLLED');
      },
    }} />);
  });
  bindingId = 'selected';
  await press('First app');
  expect(node(front)).toBe(light);
  bindingId = 'reentered';
  await act(async () => progress({ reentered: 'system' }));
  expect(node(front)).toBe(red);
  bindingId = 'manual';
  await press('Refresh');
  expect(node(front)).toBe(light);
  await act(async () => progress({ topologyChanged: 'manual' }));
  await act(async () => visibility('background'));
  bindingId = 'foreground';
  await act(async () => visibility('active'));
  expect(discovered).toEqual(['selected', 'reentered', 'manual', 'manual', 'foreground']);
  expect(reviewed).toEqual(discovered);
});

test('a late review cannot replace the new binding in the same tab', async () => {
  let release!: () => void;
  await show(async scope => {
    if (scope.sourceBindingId === 'binding-a') {
      await new Promise<void>(resolve => { release = resolve; });
      return review(scope, 'UNCONTROLLED');
    }
    return review(scope, 'PRECHECK_CONTROLLED');
  });
  await press('First app');
  const previous = sources[0];
  try {
    sources[0] = { ...previous, bindingId: 'replacement' };
    await act(async () => progress({ sourceChanged: 'app-tab-a' }));
    await act(async () => release());
    expect(queryCount).toBe(2);
    expect(node(front)).toBe(light);
  } finally {
    sources[0] = previous;
  }
});

test('node details show friendly capability descriptions and move raw metadata and evidence into Raw JSON', async () => {
  jest.useFakeTimers();
  const assuranceDeadline = Date.now() + 60_000;
  const evidenceDeadline = Date.now() + 20_000;
  downstream = ['search-instance'];
  detail = async input => ({
    reviewId: input.reviewId,
    evidence: {
      actrId: input.actrId,
      stateDigestHex: input.expectedStateDigestHex,
      verifierUrl: 'https://afp-dev.askaway.chat/verifier/v1',
      expiresAtMs: evidenceDeadline,
      workloadProfile: 'actr.container/1',
      workloadVersion: '0.1.4',
      findings: [],
      requestedCapabilities: [
        { id: 'net.https', optional: false },
        { id: 'host:local-storage.getItem', optional: true },
      ],
      components: [],
    },
  });
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      ...bridge,
      discover: async (...args) => {
        const snapshot = await bridge.discover(...args);
        snapshot.app = {
          displayName: 'Safe Chat',
          applicationTemplateId: 'safe-chat',
          providerId: 'afp-dev.askaway.chat',
          profileSequence: '1',
        };
        snapshot.packages[1] = {
          ...snapshot.packages[1],
          displayName: 'AI Assistant',
          actrType: 'afp-dev.askaway.chat/responses-container-qwen-search@0.1.2',
        };
        snapshot.instances[1] = {
          ...snapshot.instances[1],
          actrType: 'afp-dev.askaway.chat/responses-container-qwen-search@0.1.2',
        };
        snapshot.packages[2] = {
          reference: 'search',
          actrType: 'afp-dev.askaway.chat/web-search-container@0.1.2',
          dependencies: [],
        };
        snapshot.instances[2] = {
          actrType: 'afp-dev.askaway.chat/web-search-container@0.1.2',
          actrIds: ['search-instance'],
          limitReached: false,
          managedBinding: true,
        };
        snapshot.activeEdges = [['Front', 'afp-dev.askaway.chat/responses-container-qwen-search']];
        return snapshot;
      },
      getApplicationAssurance: async scope => ({
        ...graphReview(scope, [['search-instance', 'UNCONTROLLED']]),
        rows: [
          ...graphReview(scope, []).rows,
          {
            actrId: 'search-instance',
            status: 'UNCONTROLLED',
            stateDigestHex: 'digest-search',
            validUntilMs: assuranceDeadline,
            findings: [
              { code: 'POSSIBLE_EGRESS', capabilityId: 'net.https', result: 'UNCONTROLLED' },
              { code: 'POSSIBLE_EGRESS', capabilityId: 'host:clipboard.writeText', result: 'UNCONTROLLED' },
            ],
          },
        ],
      }),
    }} />);
  });
  await press('First app');
  // Canvas cards also prefer displayName when provided and fall back to package name when omitted.
  expect(texts()).toContain('AI Assistant');
  expect(texts()).toContain('web-search-container');
  expect(texts()).not.toContain('Inactive · web-search-container');
  await tap('inspect-app');
  expect(texts()).toContain('Application details');
  expect(texts()).toContain('Safe Chat');
  expect(texts()).toContain('afp-dev.askaway.chat/safe-chat@1');

  // When displayName is provided on a package, show displayName + publisher/name@version.
  await tap('node-' + service);
  expect(texts()).toContain('Actr details');
  expect(texts()).toContain('AI Assistant');
  expect(texts()).toContain('afp-dev.askaway.chat/responses-container-qwen-search@0.1.2');

  // When displayName is omitted, fall back to the package name + publisher/name@version.
  await tap('node-search-instance');
  expect(texts()).toContain('Actr details');
  expect(texts()).toContain('web-search-container');
  expect(texts()).toContain('afp-dev.askaway.chat/web-search-container@0.1.2');
  expect(texts()).toContain('One or more permissions or runtime conditions go beyond keeping your data inside this app.');
  expect(texts()).toContain('• Can send your data to external websites or online services');
  expect(texts()).toContain('• Can copy your data to the system clipboard');
  expect(texts()).toContain('Raw JSON');
  for (const hidden of [
    'More info', 'Show evidence', 'Publisher', 'Package', 'Topology', 'Discovery',
    'ActrId', 'Valid until', 'search-instance',
  ]) {
    expect(texts()).not.toContain(hidden);
  }
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"package": "search"'))).toBe(true);
  expect(texts().some(text => text.includes('"topology": "Inactive"'))).toBe(true);
  expect(texts().some(text => text.includes('"discovery": "Managed deployment binding"'))).toBe(true);
  expect(texts().some(text => text.includes('"actrId": "search-instance"'))).toBe(true);
  expect(texts().some(text => text.includes('"actrType": "afp-dev.askaway.chat/web-search-container@0.1.2"'))).toBe(true);
  expect(texts().some(text => text.includes('"evidence"'))).toBe(true);
  expect(texts().some(text => text.includes('"workloadProfile": "actr.container/1"'))).toBe(true);
  expect(texts().some(text => text.includes('"verifierUrl": "https://afp-dev.askaway.chat/verifier/v1"'))).toBe(true);

  // Evidence expiry clears the evidence field from Raw JSON without extra polling.
  await act(async () => { jest.advanceTimersByTime(20_000); });
  expect(texts().some(text => text.includes('"workloadProfile": "actr.container/1"'))).toBe(false);
  expect(texts().some(text => text.includes('"evidence"'))).toBe(false);
  expect(texts().some(text => text.includes('"package": "search"'))).toBe(true);
});

test('an unsupported host permission as the sole finding explains the policy failure without claiming egress', async () => {
  await show(async scope => ({
    source: scope,
    reviewId: 'review-' + scope.discoveryId,
    application: { status: 'UNKNOWN', unavailableCode: 'MEMBERS_UNCONFIRMED' },
    rows: [
      {
        actrId: 'front-' + scope.sourceTabId,
        status: 'UNCONTROLLED',
        validUntilMs: Date.now() + 30_000,
        stateDigestHex: 'front-digest',
        findings: [{ code: 'UNIMPLEMENTED_HOST_CAPABILITY', capabilityId: 'service.tell', result: 'UNCONTROLLED' }],
      },
      {
        actrId: 'service-' + scope.sourceTabId,
        status: 'PRECHECK_CONTROLLED',
        validUntilMs: Date.now() + 30_000,
        stateDigestHex: 'service-digest',
        findings: [{ code: 'UNVERIFIED_HOST_EVIDENCE', result: 'PRECHECK_CONTROLLED' }],
      },
    ],
  }));
  await press('First app');
  expect(node(front)).toBe(red);
  expect(appColor()).toBe(red);
  await tap('node-' + front);
  expect(texts()).toContain('Actr details');
  expect(texts()).toContain('One or more permissions or runtime conditions go beyond keeping your data inside this app.');
  expect(texts()).toContain('• Requests a device permission that is not supported');
  expect(texts()).toContain('service.tell');
  expect(texts().some(text => /external networks|retained/i.test(text))).toBe(false);
});

test('application overview hides package lookup rows and discovery error fields while keeping them in Raw JSON', async () => {
  downstream = ['worker-one'];
  let progress: ((event: DiscoveryProgressEvent) => void) | undefined;
  const discoveryFailure = 'not found: SERVICE_NOT_FOUND: no Actr of type example.com/Echo@1.0.0 in this Realm';
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      listDiscoveryTabs: bridge.listDiscoveryTabs,
      subscribeToProgress: listener => {
        progress = listener;
        return { remove() { progress = undefined; } };
      },
      discover: async (...args) => {
        const snapshot = await bridge.discover(...args);
        progress?.({
          requestId: args[3],
          update: {
            kind: 'profile',
            snapshot: { ...snapshot, discoveryId: undefined, connection: undefined, instances: [] },
          },
        });
        throw new Error(discoveryFailure);
      },
    }} />);
  });
  await press('First app');
  await tap('inspect-app');
  expect(texts()).toContain('Application details');
  expect(texts()).toContain('Unknown');
  expect(texts()).toContain('Privacy protections for your data could not be verified.');
  for (const hidden of [
    'a · Instances unchecked',
    'b · Instances unchecked',
    'c · Instances unchecked',
    'Discovery',
    discoveryFailure,
  ]) {
    expect(texts()).not.toContain(hidden);
  }
  await press('Raw JSON');
  expect(texts().some(text => text.includes(`"discoveryError": "${discoveryFailure}"`))).toBe(true);
  expect(texts().some(text => text.includes('"a": "Instances unchecked"') && text.includes('"b": "Instances unchecked"'))).toBe(true);
});

test('confidential OCI proof codes stay in Raw JSON while the verdict summarizes the guarantee', async () => {
  const scopeCommitment = 'cc817f978fe4fdaeccd178945634f4eebd095d9b471d8af713cf560e1df3d50d';
  await show(async scope => ({
    source: scope,
    reviewId: 'review-' + scope.discoveryId,
    application: { status: 'CONTROLLED', validUntilMs: Date.now() + 30_000 },
    rows: [
      {
        actrId: 'front-' + scope.sourceTabId,
        status: 'CONTROLLED',
        validUntilMs: Date.now() + 30_000,
        stateDigestHex: 'front-digest',
        findings: [],
      },
      {
        actrId: 'service-' + scope.sourceTabId,
        status: 'CONTROLLED',
        validUntilMs: Date.now() + 30_000,
        stateDigestHex: 'service-digest',
        findings: [
          { code: 'CONFIDENTIAL_RUNTIME_VERIFIED', result: 'CONTROLLED' },
          { code: 'CONFIDENTIAL_RUNTIME_SCOPE', capabilityId: scopeCommitment, result: 'CONTROLLED' },
          { code: 'EGRESS_CLOSED', result: 'CONTROLLED' },
          { code: 'CONFIDENTIAL_OCI_EGRESS_CLOSED', result: 'CONTROLLED' },
        ],
      },
    ],
  }));
  await press('First app');
  await tap('node-' + service);
  expect(texts()).toContain('Controlled');
  expect(texts()).toContain('No permissions were found to send or save your data outside this app, and the device or server running it has been independently verified.');
  for (const hidden of [
    'CONFIDENTIAL_RUNTIME_VERIFIED',
    'CONFIDENTIAL_RUNTIME_SCOPE',
    'EGRESS_CLOSED',
    'CONFIDENTIAL_OCI_EGRESS_CLOSED',
    scopeCommitment,
  ]) {
    expect(texts().some(text => text.includes(hidden))).toBe(false);
  }

  await press('Raw JSON');
  for (const preserved of ['CONFIDENTIAL_RUNTIME_VERIFIED', 'EGRESS_CLOSED', scopeCommitment]) {
    expect(texts().some(text => text.includes(preserved))).toBe(true);
  }
});

test('unknown confidential OCI findings with warnings keep proof codes hidden and never promise dedicated hardware', async () => {
  const scopeCommitment = 'cc817f978fe4fdaeccd178945634f4eebd095d9b471d8af713cf560e1df3d50d';
  await show(async scope => ({
    source: scope,
    reviewId: 'review-' + scope.discoveryId,
    application: { status: 'UNKNOWN', validUntilMs: Date.now() + 30_000 },
    rows: [
      {
        actrId: 'front-' + scope.sourceTabId,
        status: 'CONTROLLED',
        validUntilMs: Date.now() + 30_000,
        stateDigestHex: 'front-digest',
        findings: [],
      },
      {
        actrId: 'service-' + scope.sourceTabId,
        status: 'UNKNOWN',
        validUntilMs: Date.now() + 30_000,
        stateDigestHex: 'service-digest',
        findings: [
          { code: 'CONFIDENTIAL_RUNTIME_VERIFIED', result: 'UNKNOWN' },
          { code: 'CONFIDENTIAL_RUNTIME_SCOPE', capabilityId: scopeCommitment, result: 'UNKNOWN' },
          { code: 'GPU_PHYSICAL_BINDING_UNKNOWN', result: 'UNKNOWN' },
        ],
      },
    ],
  }));
  await press('First app');
  await tap('node-' + service);
  expect(texts()).toContain('Unknown');
  expect(texts()).toContain('GPU_PHYSICAL_BINDING_UNKNOWN');
  expect(texts().some(text => text.includes(scopeCommitment))).toBe(false);
  expect(texts().some(text => /dedicated|exclusive|set aside/i.test(text))).toBe(false);

  await press('Raw JSON');
  expect(texts().some(text => text.includes(`"capabilityId": "${scopeCommitment}"`))).toBe(true);
});

test('empty limited instance lookup explains that no running instance could be found alongside the lookup limit', async () => {
  await act(async () => {
    screen = create(<ActrDiscoveryPage tabId="system" bridge={{
      ...bridge,
      discover: async (...args) => ({
        ...await bridge.discover(...args),
        connection: undefined,
        instances: [
          { actrType: 'Front', actrIds: [], limitReached: false },
          { actrType: 'Echo', actrIds: [], limitReached: true },
        ],
      }),
    }} />);
  });
  await press('First app');
  await tap('node-missing-b');
  expect(texts()).toContain('Unknown');
  expect(texts()).toContain('No running instance could be found.');
  expect(texts()).toContain('Instance lookup limit reached');
  expect(texts().some(text => /not running right now/i.test(text))).toBe(false);
  await press('Raw JSON');
  expect(texts().some(text => text.includes('"discovery": "No instances discovered"'))).toBe(true);
});

test.each([
  ['zh-Hans', 'legacy', zhHans],
  ['zh_CN', 'i18n', zhHans],
  ['zh-Hans-CN', 'bridgeless', zhHans],
  ['zh-Hant', 'legacy', zhHant],
  ['zh-TW', 'bridgeless', zhHant],
  ['zh_HK', 'i18n', zhHant],
  ['zh-MO', 'legacy', zhHant],
] as const)('renders localized Chinese assurance copy in %s via %s', async (language, host, copy) => {
  const scopeCommitment = 'cc817f978fe4fdaeccd178945634f4eebd095d9b471d8af713cf560e1df3d50d';
  i18nConstants.localeIdentifier = host === 'i18n' ? language : undefined;
  const settings = { AppleLanguages: host === 'i18n' ? [] : [language] };
  nativeModules.SettingsManager = host === 'bridgeless' ? { getConstants: () => ({ settings }) } : { settings };

  await show(async scope => ({
    source: scope,
    reviewId: 'review-' + scope.discoveryId,
    application: { status: 'UNCONTROLLED', validUntilMs: Date.now() + 30_000 },
    rows: [
      {
        actrId: 'front-' + scope.sourceTabId,
        status: 'UNCONTROLLED',
        validUntilMs: Date.now() + 30_000,
        stateDigestHex: 'front-digest',
        findings: [
          { code: 'POSSIBLE_EGRESS', capabilityId: 'net.https', result: 'UNCONTROLLED' },
          { code: 'POSSIBLE_EGRESS', capabilityId: 'host:clipboard.writeText', result: 'UNCONTROLLED' },
        ],
      },
      {
        actrId: 'service-' + scope.sourceTabId,
        status: 'CONTROLLED',
        validUntilMs: Date.now() + 30_000,
        stateDigestHex: 'service-digest',
        findings: [
          { code: 'CONFIDENTIAL_RUNTIME_VERIFIED', result: 'CONTROLLED' },
          { code: 'CONFIDENTIAL_RUNTIME_SCOPE', capabilityId: scopeCommitment, result: 'CONTROLLED' },
          { code: 'EGRESS_CLOSED', result: 'CONTROLLED' },
        ],
      },
    ],
  }));

  await press('First app');
  expect(texts()).toContain(copy.statuses.CONTROLLED);
  expect(texts()).toContain(copy.statuses.PRECHECK_CONTROLLED);
  expect(texts()).toContain(copy.statuses.UNCONTROLLED);

  await tap('node-' + service);
  expect(texts()).toContain(copy.ui.actrDetails);
  expect(texts()).toContain(copy.ui.close);
  expect(texts()).toContain(copy.ui.rawJson);
  expect(texts()).toContain(copy.summaries.CONTROLLED);
  expect(texts().some(text => text.includes(scopeCommitment))).toBe(false);

  await press(copy.ui.rawJson);
  expect(texts()).toContain(copy.ui.hideJson);
  expect(texts().some(text => text.includes(scopeCommitment))).toBe(true);

  await tap('node-' + front);
  expect(texts()).toContain(copy.summaries.UNCONTROLLED);
  expect(texts()).toContain('• ' + copy.egressCapabilities['net.https']);
  expect(texts()).toContain('• ' + copy.egressCapabilities['host:clipboard.writeText']);
});
