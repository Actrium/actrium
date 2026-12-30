import { V1_COMPONENTS } from 'keel/v1';
import { validateServiceCapabilities } from './service-capabilities';

/**
 * Capability layering and effective-set computation.
 *
 * The four layers follow v1 05 §7 / 06 §5.3:
 *   1. Front capability     — callable Host methods (`host:service.call`, `host:*`)
 *   2. Component whitelist  — Keel components a Guest may render
 *   3. Platform permission  — OS-level grants (camera/mic/location/notifications)
 *   4. Service capability   — workspace/network/actr/shell capabilities
 *
 * The attribute set follows `capability-tiers.zh.md` §4 (audience, grant,
 * defaults, broker, sandbox). Capability data is intentionally data-only so
 * the system-app audience can reuse the same structures later.
 */

export type CapabilityAudience = 'third_party' | 'system';
export type CapabilityGrant = 'none' | 'user' | 'admin' | 'elevated';
export type OsPermission = 'camera' | 'microphone' | 'location' | 'notifications';

export type CapabilityDefinition = {
  platforms?: readonly HostPlatform[];
  /** Additional permission for an existing RPC, without an importable method. */
  grantOnly?: boolean;
  audience: CapabilityAudience;
  requiresGrant: CapabilityGrant;
  /** OS permission this capability needs, or undefined for non-OS capabilities. */
  osPermission?: OsPermission;
  /** Consumed at call time by the broker; not part of the effective set. */
  requiresBroker: boolean;
  /** Consumed by the sandbox at call time; not part of the effective set. */
  requiresSandbox: boolean;
  /**
   * True only once the Host has a working implementation. A capability can be
   * declared in the contract (builds accept its import) while still being a
   * throwing placeholder; such capabilities never enter the effective set.
   */
  implemented: boolean;
};

export type HostPlatform = 'macos' | 'windows' | 'android' | 'ios';

const voicePlatforms = ['macos', 'ios', 'android'] as const;

const policies = {
  'host:service.call': {
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: true,
  },
  'host:service.tell': {
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: false,
  },
  'host:service.on': {
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: true,
  },
  'host:service-stream.send': {
    audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:service-stream.closeUpload': {
    audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:service-stream.register': {
    audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:service-stream.unregister': {
    audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:service-stream.onChunk': {
    audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:assets.read': {
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: false,
  },
  'host:clipboard.writeText': {
    audience: 'third_party',
    requiresGrant: 'user',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: true,
  },
  'host:tab.setActiveTopology': {
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: true,
  },
  'host:tab.setTitle': {
    platforms: ['macos', 'windows', 'android'],
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: true,
  },
  'host:local-storage.getItem': {
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: true,
    requiresSandbox: true,
    implemented: true,
  },
  'host:local-storage.setItem': {
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: true,
    requiresSandbox: true,
    implemented: true,
  },
  'host:local-storage.removeItem': {
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: true,
    requiresSandbox: true,
    implemented: true,
  },
  'host:local-storage.replaceItems': {
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: true,
    requiresSandbox: true,
    implemented: true,
  },
  'host:notifications.show': {
    audience: 'third_party',
    requiresGrant: 'user',
    osPermission: 'notifications',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: false,
  },
  'host:camera.capturePhoto': {
    audience: 'third_party',
    requiresGrant: 'user',
    osPermission: 'camera',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: false,
  },
  'host:microphone.record': {
    audience: 'third_party',
    requiresGrant: 'user',
    osPermission: 'microphone',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: false,
  },
  'host:speech.recognize': {
    platforms: voicePlatforms,
    audience: 'third_party',
    requiresGrant: 'user',
    // The speech adapter checks system permissions in the recording process.
    requiresBroker: false,
    requiresSandbox: true,
    implemented: true,
  },
  'host:speech.onInterimResult': {
    platforms: voicePlatforms,
    audience: 'third_party',
    // Subscribers only receive results from their Guest's authorized recognize call.
    requiresGrant: 'none',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: true,
  },
  'host:speech.stop': {
    platforms: voicePlatforms,
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: true,
  },
  'host:speech.onStateChange': {
    platforms: voicePlatforms,
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: true,
  },
  'host:tts.speak': {
    platforms: voicePlatforms,
    audience: 'third_party',
    requiresGrant: 'user',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: true,
  },
  'host:tts.stop': {
    platforms: voicePlatforms,
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: true,
  },
  'host:location.getCurrentPosition': {
    audience: 'third_party',
    requiresGrant: 'user',
    osPermission: 'location',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: false,
  },
  'host:external-link.open': {
    audience: 'third_party',
    requiresGrant: 'user',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: false,
  },
  'host:navigate.navigate': {
    audience: 'third_party',
    requiresGrant: 'none',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: false,
  },
  'host:file-import.pick': {
    audience: 'third_party',
    requiresGrant: 'user',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: true,
  },
  'host:file-import.openPreview': {
    audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:file-import.release': {
    audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:file-import.read': {
    audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:file-import.thumbnail': {
    audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:file-reference.write': {
    platforms: ['macos', 'windows'], grantOnly: true, audience: 'third_party', requiresGrant: 'user',
    requiresBroker: true, requiresSandbox: true, implemented: true,
  },
  'host:fs.edit': {
    platforms: ['macos', 'windows'], audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:fs.write': {
    platforms: ['macos', 'windows'], audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:file-storage.get': {
    audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:file-storage.remove': {
    audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:file-storage.save': {
    audience: 'third_party', requiresGrant: 'none',
    requiresBroker: false, requiresSandbox: true, implemented: true,
  },
  'host:file-export.save': {
    audience: 'third_party',
    requiresGrant: 'user',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: true,
  },
  'host:share.share': {
    audience: 'third_party',
    requiresGrant: 'user',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: false,
  },
  'host:net.request': {
    audience: 'third_party',
    requiresGrant: 'user',
    requiresBroker: true,
    requiresSandbox: true,
    implemented: false,
  },
  'host:system-diagnostics.view': {
    audience: 'system',
    requiresGrant: 'admin',
    requiresBroker: false,
    requiresSandbox: true,
    implemented: false,
  },
} satisfies Record<`host:${string}.${string}`, CapabilityDefinition>;

export type FrontCapability = keyof typeof policies;
export const FRONT_CAPABILITY_DEFINITIONS: FrontCapabilityDefinitions = policies;
export const FRONT_CAPABILITIES = Object.keys(policies) as readonly FrontCapability[];

export function supportedCapabilities(platform?: HostPlatform): ReadonlySet<FrontCapability> {
  return new Set(FRONT_CAPABILITIES.filter(name => {
    const { implemented, platforms } = FRONT_CAPABILITY_DEFINITIONS[name];
    return implemented && (!platform || !platforms || platforms.includes(platform));
  }));
}

// Shared JS implementations can be linked even when a native adapter is unavailable.
// Per-platform authorization and exported catalogs use the narrower set above.
export const HOST_SUPPORTED_CAPABILITIES = supportedCapabilities();

// Keep the Host registry policy and the Product v1 compiler on the same list.
export const COMPONENT_WHITELIST = V1_COMPONENTS;

export type AllowedComponent = (typeof COMPONENT_WHITELIST)[number];

export type FrontCapabilityInput = {
  declared: readonly string[];
  /**
   * Canonical method and module names are accepted.
   * Placeholder capabilities are filtered by `implemented` even when they
   * appear here; production callers should still pass a real support set such
   * as `HOST_SUPPORTED_CAPABILITIES`.
   */
  hostSupported: ReadonlySet<string>;
  /** Reserved for native Hosts; v1 currently opens JS Guests only. */
  guestKind: 'js' | 'native';
  /** Method-level capabilities whose required grant has been satisfied. */
  grants: ReadonlySet<string>;
  /** OS permissions currently granted by the platform. */
  platform: ReadonlySet<OsPermission>;
  session: {
    state: 'active' | 'suspended' | 'expired' | 'detached';
    allowedCapabilities: ReadonlySet<string>;
  };
  audience: CapabilityAudience;
};

export type FrontCapabilityDefinitions = Record<
  FrontCapability,
  CapabilityDefinition
>;

export type ServiceCapabilityInput = {
  declared: readonly string[];
  hostSupported: ReadonlySet<string>;
  policy: ReadonlySet<string>;
  session: ReadonlySet<string>;
};

/**
 * Service capabilities are per-instance. v1 currently opens JS Guests only, so
 * the result is the third-party set; system instances will add their own
 * audience rule when that path exists.
 */
export function computeServiceCapabilities(
  input: ServiceCapabilityInput
): string[] {
  return validateServiceCapabilities(input.declared).valid.filter(
    (capability) =>
      input.hostSupported.has(capability) &&
      input.policy.has(capability) &&
      input.session.has(capability)
  );
}
