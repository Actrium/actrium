import { I18nManager, NativeModules } from 'react-native';
import zhHansJson from './locales/zh-Hans/discovery.json';
import zhHantJson from './locales/zh-Hant/discovery.json';

export const enDiscoveryCopy = {
  statuses: {
    CONTROLLED: 'Controlled',
    PRECHECK_CONTROLLED: 'Precheck Controlled',
    UNKNOWN: 'Unknown',
    UNCONTROLLED: 'Uncontrolled',
  },
  summaries: {
    CONTROLLED: 'No permissions were found to send or save your data outside this app, and the device or server running it has been independently verified.',
    PRECHECK_CONTROLLED: 'No known permissions were found to send or save your data outside this app, but full verification is incomplete.',
    UNKNOWN: 'Privacy protections for your data could not be verified.',
    UNCONTROLLED: 'One or more permissions or runtime conditions go beyond keeping your data inside this app.',
  },
  reasons: {
    NATIVE_RUNTIME: 'Runs directly on the device without isolated privacy restrictions.',
    UNKNOWN_PROFILE: 'Runs in an unrecognized environment that cannot be verified.',
    UNKNOWN_HOST_CAPABILITY_CATALOG: 'The permissions available on this device or server could not be verified.',
    UNKNOWN_HOST_COMPONENT: 'Uses an unrecognized device feature that cannot be verified.',
    UNIMPLEMENTED_HOST_CAPABILITY: 'Requests a device permission that is not supported',
    POSSIBLE_EGRESS: 'Can send or save your data outside this app',
    UI_OUTPUT: 'Displays content on your screen.',
    UNCLASSIFIED_CAPABILITY: 'Requests an unrecognized permission whose privacy impact cannot be verified',
    UNVERIFIED_PACKAGE_ARTIFACT: 'The official signed software for this component could not be verified.',
    UNVERIFIED_HOST_EVIDENCE: 'No permissions were found to send or save your data outside this app, but the device or server running it has not been independently verified.',
    EVIDENCE_UNAVAILABLE: 'This component has not reported its privacy status yet.',
    EVIDENCE_INVALID: 'The privacy status report for this component could not be verified.',
    ASSURANCE_PENDING: 'Privacy verification is in progress…',
    ASSURANCE_EXPIRED: 'This privacy check has expired. Refresh to verify again.',
    ASSURANCE_INVALID: 'The authenticity of this privacy check result could not be verified.',
    ASSURANCE_QUERY_LIMIT: 'Too many running instances are active to verify in a single check.',
    PACKAGE_UNCONFIRMED: 'The software version running in this component could not be confirmed.',
    MEMBERS_UNCONFIRMED: 'The complete set of components in this app could not be confirmed.',
    MEMBER_ASSURANCE_UNAVAILABLE: 'One or more components have not completed privacy verification yet.',
    VERIFIER_NOT_CONFIGURED: 'Privacy verification is not enabled for this app.',
    VERIFIER_UNAVAILABLE: 'The privacy verification service is temporarily unavailable.',
    VERIFIER_TRUST_INVALID: 'A trusted connection to the privacy verification service could not be established.',
    POLICY_UNSUPPORTED: 'The privacy policy for this app has changed or is currently unsupported.',
    STATE_CHANGED: 'This component changed during verification. Refresh to view the latest status.',
    discovery_service_changed: 'The app connection has changed. Refresh to view the latest status.',
    PERMISSION_DENIED: 'You do not have permission to view detailed verification data.',
    UNAUTHENTICATED: 'Your session could not be verified to run this privacy check.',
  },
  egressCapabilities: {
    'net.https': 'Can send your data to external websites or online services',
    'net.http': 'Can send your data to external destinations without encryption',
    'fs.data.read-write': 'Can save persistent files that remain after you close this app',
    'wasi.data.read-write': 'Can save persistent files that remain after you close this app',
    'host:file-storage.save': 'Can save persistent files that remain after you close this app',
    'host:local-storage.setItem': 'Can save your data locally on this device',
    'host:local-storage.replaceItems': 'Can save or overwrite your data locally on this device',
    'host:clipboard.writeText': 'Can copy your data to the system clipboard',
    'host:clipboard.write': 'Can copy your data to the system clipboard',
    'host:file-export.save': 'Can save or export files to this device',
    'host:fs.write': 'Can save files to folders you select on this device',
    'host:fs.edit': 'Can edit files you open on this device',
    'host:file-reference.write': 'Can save changes back to files you opened',
    'host:file-import.openPreview': 'Can open imported files in another app on this device',
    'host:speech.recognize': 'Can send your voice audio to a speech recognition service',
    'host:tts.speak': 'Can send your text to a speech playback service',
    'host:tab.setTitle': 'Can change the title of this browser tab',
    'host:oci.guest-log': 'Can record activity logs on the server',
    'host:wasm.guest-log': 'Can record activity logs on this device',
    'host:wasm.legacy-rpc': 'Can exchange data with other components through an older, unchecked channel',
    'actr.stream.send': 'Can stream your data outside standard privacy boundary checks',
  },
  missingStates: {
    'Shared candidates · membership unconfirmed': 'Candidate instances were found, but their assigned component has not been confirmed.',
    'Discovering instances…': 'Searching for running instances…',
    'No current managed binding': 'No active connection is currently assigned to this component.',
    'No instances discovered': 'No running instance could be found.',
    'Instances unchecked': 'Running instances have not been checked yet.',
  },
  ui: {
    applicationDetails: 'Application details',
    actrDetails: 'Actr details',
    connectionDetails: 'Connection details',
    multipleConnections: 'Multiple connections',
    sharedCandidate: 'Shared candidate',
    sharedCandidates: 'Shared candidates',
    candidate: 'Candidate',
    inactive: 'Inactive',
    active: 'Active',
    close: 'Close',
    rawJson: 'Raw JSON',
    hideJson: 'Hide JSON',
    checkingAccess: 'Checking access…',
    verifier: 'Verifier',
    chooseConnection: 'Choose a connection',
    packages: 'Packages',
    topology: 'Topology',
    declaredDependencies: 'Declared dependencies',
    authenticatedChannel: 'Authenticated channel',
    from: 'From',
    to: 'To',
    unconnectedLink: 'Included in the app configuration. No live connection has been confirmed.',
    possiblePackages: 'Possible packages',
    unconfirmedCandidate: 'This running instance has not been matched to a specific component yet.',
    lookup: 'Lookup',
    lookupLimitReached: 'Instance lookup limit reached',
    applicationTabs: 'Application Tabs',
    refresh: 'Refresh',
    loading: 'Loading…',
    chooseApplicationTab: 'Choose an application tab',
    openAppHint: 'Open an application in a tab to discover its ACTRs.',
    fit: 'Fit',
  },
} as const;

export type DiscoveryCopy = {
  statuses: Record<keyof typeof enDiscoveryCopy.statuses, string>;
  summaries: Record<keyof typeof enDiscoveryCopy.summaries, string>;
  reasons: Record<keyof typeof enDiscoveryCopy.reasons, string>;
  egressCapabilities: Record<keyof typeof enDiscoveryCopy.egressCapabilities, string>;
  missingStates: Record<keyof typeof enDiscoveryCopy.missingStates, string>;
  ui: Record<keyof typeof enDiscoveryCopy.ui, string>;
};

const zhHansDiscoveryCopy: DiscoveryCopy = zhHansJson;
const zhHantDiscoveryCopy: DiscoveryCopy = zhHantJson;

type SettingsManagerShape = {
  settings?: { AppleLanguages?: string[] };
  getConstants?: () => { settings?: { AppleLanguages?: string[] } };
};

export function resolveDiscoveryLanguage(): string | undefined {
  const manager = (NativeModules as { SettingsManager?: SettingsManagerShape } | undefined)?.SettingsManager;
  const settings = manager?.settings ?? manager?.getConstants?.()?.settings;
  const appleLanguage = settings?.AppleLanguages?.[0];
  if (appleLanguage) return appleLanguage;
  const i18n = I18nManager as { getConstants?: () => { localeIdentifier?: string } } | undefined;
  return i18n?.getConstants?.()?.localeIdentifier;
}

export function discoveryCopy(language = resolveDiscoveryLanguage()): DiscoveryCopy {
  if (!language || !/^zh(?:[-_]|$)/i.test(language)) return enDiscoveryCopy;
  return /^zh[-_](?:Hant|TW|HK|MO)(?:[-_]|$)/i.test(language)
    ? zhHantDiscoveryCopy
    : zhHansDiscoveryCopy;
}
