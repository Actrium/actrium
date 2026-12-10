import React from 'react';
import { afterEach, expect, jest, mock, test } from 'bun:test';
import type {
  AssuranceBridge, AssuranceReview, AssuranceScope, AssuranceStatus,
} from './discovery-assurance';

type TestNode = {
  children: (string | TestNode)[];
  findAllByType(type: string): TestNode[];
  props: { onPress?: () => void | Promise<void> };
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
const bridge = {
  listDiscoveryTabs: async () => sources,
  discover: async (_tab: string, sourceTabId: string, _binding: string, request: number) => ({
    discoveryId: 'discovery-' + request,
    realm: sources.find(source => source.tabId === sourceTabId)?.realm,
    frontType: 'Front',
    frontId: 'front-' + sourceTabId,
    serviceType: 'Echo',
    serviceId: 'service-' + sourceTabId,
    dependencies: [],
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
const { summarizeLocalAttach } = await import('./discovery-assurance');
const { ActrDiscoveryPage } = await import('./ActrDiscoveryPage');

let screen: TestScreen | undefined;
function texts(node = screen!.root) {
  return node.findAllByType('Text').map(text => text.children.join(''));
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
  expect(texts()).toContain('Front Actr');
  expect(texts()).toContain('Echo');
  expect(texts()).toContain('This Realm does not configure a Verifier');
  expect(queryCount).toBe(1);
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

test('summarizeLocalAttach computes weakest status, red override, and expiry across live nodes', () => {
  const now = 10_000;
  const green = (validUntilMs = 20_000) => ({ status: 'VERIFIED_GREEN' as const, validUntilMs });
  const precheck = (validUntilMs = 15_000) => ({ status: 'PRECHECK_GREEN' as const, validUntilMs });
  const yellow = (validUntilMs = 12_000) => ({ status: 'PRECHECK_YELLOW' as const, validUntilMs });
  const red = (validUntilMs = 18_000) => ({ status: 'PRECHECK_RED' as const, validUntilMs });
  const unverified = { status: 'UNVERIFIED' as const, unavailableCode: 'ASSURANCE_PENDING', validUntilMs: null };

  expect(summarizeLocalAttach(green(20_000), precheck(15_000), now)).toEqual({
    status: 'PRECHECK_GREEN',
    validUntilMs: 15_000,
  });
  expect(summarizeLocalAttach(precheck(15_000), yellow(12_000), now)).toEqual({
    status: 'PRECHECK_YELLOW',
    validUntilMs: 12_000,
  });
  expect(summarizeLocalAttach(green(), unverified, now)).toEqual({
    status: 'UNVERIFIED',
    unavailableCode: 'ASSURANCE_PENDING',
    validUntilMs: null,
  });
  // Red overrides unverified on the other node.
  expect(summarizeLocalAttach(unverified, red(18_000), now)).toEqual({
    status: 'PRECHECK_RED',
    validUntilMs: 18_000,
  });
  // Expired node flips summary to UNVERIFIED (ASSURANCE_EXPIRED).
  expect(summarizeLocalAttach(green(20_000), precheck(10_000), now)).toEqual({
    status: 'UNVERIFIED',
    unavailableCode: 'ASSURANCE_EXPIRED',
    validUntilMs: null,
  });
});

test('renders Local Attach summary when server returns MEMBERS_UNCONFIRMED and retracts on reconnect', async () => {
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
  expect(texts()).toContain('Application members are unconfirmed');
  expect(texts()).toContain('Local Attach summary');
  expect(texts()).toContain('Package precheck passed (Host unverified)');

  // Switching to another source tab invalidates the previous Local Attach summary.
  await press('Realm Tabs');
  await press('Second app');
  expect(texts()).not.toContain('Local Attach summary');
  expect(texts()).toContain('The Service connection changed. Refresh the graph.');
});
