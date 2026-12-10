/**
 * ActriumGuestHost — the RN root component running inside :rendererN processes.
 *
 * The host process verifies the .actr package (four-layer funnel), ships the
 * bytes over Binder, and the renderer extracts guest.bundle.js into
 * RendererGuestModule. This component verifies the signed v1 capability
 * manifest again and exposes the same Host contract used by macOS.
 */
import React, { useEffect, useMemo, useState } from 'react';
import {
  AppRegistry,
  NativeEventEmitter,
  NativeModules,
  Pressable,
  StyleSheet,
  Text,
  View,
} from 'react-native';
import { Engine } from 'keel';
import { DefaultComponents, EngineView } from 'keel/host/preset';
import { createHostModules } from './actrium-runtime/src/runtime-host/host-modules';
import { bindV1HostModules, verifyV1RuntimeGuest } from './actrium-runtime/src/runtime-host/v1-guest';
import { createNativeServiceEventSource } from './actrium-runtime/src/runtime-host/service-events';
import { NativeServiceStreams } from './actrium-runtime/src/runtime-host/service-streams';
import { GuestTTS } from './actrium-runtime/src/runtime-host/guest-tts';
import { Svg } from './actrium-runtime/src/runtime-host/guest-svg-renderer.rnsvg';

const { RendererGuestModule, KeelSandboxNative } = NativeModules;

// Android does not auto-install the sandbox JSI globals (unlike the iOS
// constructor swizzle). Install QuickJS before constructing any Engine.
if (KeelSandboxNative) {
  try {
    const installed = KeelSandboxNative.installEngine('quickjs');
    console.log(`[ActriumGuestHost] QuickJS sandbox JSI install -> ${installed}`);
  } catch (e) {
    console.error('[ActriumGuestHost] sandbox JSI install failed', e);
  }
} else {
  console.error('[ActriumGuestHost] KeelSandboxNative module is missing');
}

const rendererEvents = RendererGuestModule ? new NativeEventEmitter(RendererGuestModule) : null;
const speechSessions = new Map();
const revocationListeners = new Map();
let speechSessionSequence = 0;

rendererEvents?.addListener('guestSpeechEvent', (raw) => {
  const event = parseEventPayload(raw);
  const session = speechSessions.get(event.sessionId);
  if (!session || session.tabId !== event.tabId) return;
  if (event.type === 'interim') session.onInterim?.({ text: event.text ?? '' });
  if (event.type === 'state') session.onState?.({ state: event.state });
});

rendererEvents?.addListener('capabilityRevoked', (raw) => {
  const event = parseEventPayload(raw);
  for (const registration of revocationListeners.get(event.capability) ?? []) {
    // Legacy unscoped events reach every root. Scoped events belong only to
    // the displayed revision; a concurrently mounted candidate must not react.
    if (!eventMatchesRevision(raw, registration.frontRevision)) continue;
    registration.listener();
  }
});

const MAX_PULL_ATTEMPTS = 20;
const PULL_INTERVAL_MS = 300;

/** Sends a sandbox capability invocation through the verified tab's renderer
 *  channel. The host resolves the origin from tabId; JS cannot choose it. */
async function invokeHostCapability(tabId, frontRevision, moduleId, exportName, input) {
  if (!RendererGuestModule) throw new Error('RendererGuestModule is unavailable');
  const resultJson = await RendererGuestModule.invokeCapability(
    tabId,
    frontRevision,
    moduleId,
    exportName,
    JSON.stringify(input ?? null),
  );
  return JSON.parse(resultJson);
}

function onCapabilityRevoked(frontRevision, capability, listener) {
  const listeners = revocationListeners.get(capability) ?? new Set();
  const registration = { frontRevision, listener };
  listeners.add(registration);
  revocationListeners.set(capability, listeners);
  return () => {
    listeners.delete(registration);
    if (!listeners.size) revocationListeners.delete(capability);
  };
}

/** Host->renderer broadcasts arrive scoped as { frontRevision, payload }: a
 *  committed candidate and the still-displayed guest can be running at the
 *  same time, and only the revision currently on screen may react. An empty
 *  frontRevision predates any commit and reaches every root. */
function parseEventPayload(raw) {
  const body = raw && typeof raw === 'object' && 'payload' in raw ? raw.payload : raw;
  return typeof body === 'string' ? JSON.parse(body) : body;
}

/** Drops events scoped to another revision; see [parseEventPayload]. */
function eventMatchesRevision(raw, frontRevision) {
  return !raw || typeof raw !== 'object' || !raw.frontRevision ||
    raw.frontRevision === frontRevision;
}

function nativeServiceEmitter(frontRevision) {
  return {
    addListener: (_eventName, listener) => rendererEvents.addListener('realmServiceEvent', (raw) => {
      if (!eventMatchesRevision(raw, frontRevision)) return;
      listener(parseEventPayload(raw));
    }),
  };
}

/** Native adapters shared with the macOS Host implementation. Each operation
 *  crosses the origin-scoped broker; no guest capability is implemented by a
 *  local echo or a synthetic success response. */
function createAndroidHostAdapters(tabId, frontRevision, profile) {
  const invoke = (moduleId, method, input) =>
    invokeHostCapability(tabId, frontRevision, moduleId, method, input);
  const authorizeCapability = (capability) => invoke('host:authorization', 'authorize', { capability });
  const onRevoked = (capability, listener) =>
    onCapabilityRevoked(frontRevision, capability, listener);
  const streamSubscriptions = new Map();
  const serviceBridge = {
    subscribeServiceEvents: async (ownerTabId, events) => {
      const result = await invoke('host:service', 'subscribeEvents', { events });
      return result.subscriptionId;
    },
    unsubscribeServiceEvents: (_ownerTabId, subscriptionId) => {
      const streamId = streamSubscriptions.get(subscriptionId);
      streamSubscriptions.delete(subscriptionId);
      const request = streamId
        ? invoke('host:service-stream', 'unregister', { streamId })
        : invoke('host:service', 'unsubscribeEvents', { subscriptionId });
      void request.catch((error) => {
        console.warn('[ActriumGuestHost] Service unsubscribe failed', error);
      });
    },
    subscribeServiceStream: async (_ownerTabId, streamId) => {
      const result = await invoke('host:service-stream', 'register', { streamId });
      streamSubscriptions.set(result.subscriptionId, streamId);
      return result.subscriptionId;
    },
  };
  const events = JSON.parse(profile.capabilities).hostModules?.service?.events ?? [];
  const serviceEventSource = events.length
    ? createNativeServiceEventSource(serviceBridge, tabId, events, () => nativeServiceEmitter(frontRevision))
    : undefined;
  const serviceStreams = new NativeServiceStreams(
    tabId,
    serviceBridge,
    (listener) => {
      const subscription = nativeServiceEmitter(frontRevision).addListener('realmServiceEvent', listener);
      return () => subscription.remove();
    },
  );
  const tts = new GuestTTS({
    bridge: {
      speak: (sessionId, text, locale, voice) =>
        invoke('host:tts', 'speak', { sessionId, text, locale, voice }),
      stop: (sessionId) => invoke('host:tts', 'stop', { sessionId }),
    },
    authorize: authorizeCapability,
    onRevoked,
    onCleanupError: (error) => console.warn('[ActriumGuestHost] TTS cleanup failed', error),
  });

  return {
    adapters: {
      hasServiceCapability: profile.permissions.includes('service.call'),
      hasServiceOnCapability: profile.permissions.includes('service.on'),
      callActr: (request) => invoke('host:service', 'call', request),
      serviceEventSource,
      serviceStreams,
      sendServiceUpload: (input) => invoke('host:service-stream', 'send', input),
      closeServiceUpload: (input) => invoke('host:service-stream', 'closeUpload', input),
      authorizeCapability,
      onCapabilityRevoked: onRevoked,
      writeClipboardText: async (text) => invoke('host:clipboard', 'writeText', { text }),
      setTabTitle: (title) => {
        void invoke('host:tab', 'setTitle', { title }).catch((error) => {
          console.warn('[ActriumGuestHost] Tab title update failed', error);
        });
      },
      localStorage: (operation, input) => invoke('host:local-storage', operation, input),
      pickFiles: (input) => invoke('host:file-import', 'pick', input),
      saveFile: (input) => invoke('host:file-export', 'save', input),
      openFilePreview: async (fileId) => invoke('host:file-import', 'openPreview', { fileId }),
      releaseCachedFile: async (fileId) => invoke('host:file-import', 'release', { fileId }),
      recognizeSpeech: (input, onInterim, onState) => {
        speechSessionSequence += 1;
        const sessionId = `android-speech-${speechSessionSequence}`;
        speechSessions.set(sessionId, { tabId, onInterim, onState });
        return invoke('host:speech', 'recognize', { ...input, sessionId }).finally(() => {
          speechSessions.delete(sessionId);
        });
      },
      stopSpeech: () => invoke('host:speech', 'stop', {}),
      tts,
    },
    cleanup: () => {
      serviceStreams.dispose();
      // This map is shared by every tab in the renderer process.
      for (const [sessionId, session] of speechSessions) {
        if (session.tabId === tabId) speechSessions.delete(sessionId);
      }
      void tts.dispose();
    },
  };
}

// Menu and Select still need an Android popup presenter. Keeping them separate
// from the Host RPC adapter makes that UI dependency explicit.
function SmokeTestMenu({ children, style }) {
  return <View style={style}>{children}</View>;
}

function SmokeTestSelect({ options = [], value, style }) {
  const selected = Array.isArray(options)
    ? options.find((option) => option?.value === value)
    : null;
  return (
    <View style={style}>
      <Text>{selected?.label ?? String(value ?? '')}</Text>
    </View>
  );
}

// Mirrors the macOS GuestButton in StandaloneGuestApp.tsx: a Pressable that
// renders children when provided (guests nest Svg icons inside Buttons),
// falling back to the title text. The keel preset Button wraps RN Button and
// drops children, so it cannot be used here.
function GuestButton({
  title,
  onPress,
  color = '#2563eb',
  disabled = false,
  style,
  children,
  accessibilityLabel,
  testID,
}) {
  return (
    <Pressable
      accessibilityRole='button'
      accessibilityLabel={accessibilityLabel ?? title}
      testID={testID}
      disabled={disabled}
      onPress={() => onPress?.()}
      style={({ pressed }) => [{
        alignItems: 'center',
        backgroundColor: disabled ? '#31527f' : color,
        borderRadius: 10,
        padding: 14,
      }, style, pressed && { opacity: 0.8 }]}
    >
      {children ?? <Text style={{ color: '#ffffff', fontSize: 16, fontWeight: '600' }}>
        {title}
      </Text>}
    </Pressable>
  );
}

function registeredComponents(manifest) {
  const available = {
    View: DefaultComponents.View,
    Text: DefaultComponents.Text,
    ScrollView: DefaultComponents.ScrollView,
    TextInput: DefaultComponents.TextInput,
    Button: GuestButton,
    FlatList: DefaultComponents.FlatList,
    Switch: DefaultComponents.Switch,
    Menu: SmokeTestMenu,
    Select: SmokeTestSelect,
    Svg,
  };
  const selected = {};
  for (const name of manifest.components) {
    if (name === 'ImageAsset') {
      selected.Image = DefaultComponents.Image;
      selected.ImageAsset = DefaultComponents.Image;
    } else if (available[name]) {
      selected[name] = available[name];
    }
  }
  return selected;
}

function ActriumGuestHost({ tabId, frontRevision }) {
  const [source, setSource] = useState(null);
  const [profile, setProfile] = useState(null);
  const [error, setError] = useState(null);

  const verification = useMemo(() => {
    if (!source || !profile) return null;
    if (typeof profile.capabilities !== 'string' || !Array.isArray(profile.permissions)) {
      return { ok: false, details: ['The package has no valid capability metadata.'] };
    }
    return verifyV1RuntimeGuest(source, profile.capabilities, profile.permissions);
  }, [source, profile]);

  const engineBundle = useMemo(() => {
    if (!source || !profile || !verification?.ok) return null;
    const native = createAndroidHostAdapters(tabId, frontRevision, profile);
    const subscriptions = new Set();
    const hostModules = createHostModules({
      ...native.adapters,
      trackServiceEventSubscription: (cleanup) => {
        subscriptions.add(cleanup);
        return () => subscriptions.delete(cleanup);
      },
    });
    const engine = new Engine({
      sandbox: 'quickjs',
      debug: __DEV__,
      ...bindV1HostModules(
        verification.linkage,
        hostModules,
        native.adapters.authorizeCapability,
      ),
      requireWhitelist: verification.manifest.imports.filter((id) => !id.startsWith('host:')),
      restrictToRegisteredComponents: true,
      textNodeRenderer: DefaultComponents.Text,
    });
    engine.register(registeredComponents(verification.manifest));
    return {
      engine,
      cleanup: () => {
        for (const cleanup of subscriptions) cleanup();
        subscriptions.clear();
        native.cleanup();
      },
    };
  }, [source, profile, tabId, frontRevision, verification]);

  useEffect(() => () => engineBundle?.cleanup(), [engineBundle]);

  useEffect(() => {
    let mounted = true;
    let attempts = 0;
    const pull = () => {
      if (!mounted || !RendererGuestModule) return;
      // One process hosts multiple tabs and concurrent revisions of the same
      // tab, so the pull is keyed by (tabId, frontRevision) — each root gets
      // its own package and profile and cannot read a newer commit's code.
      Promise.all([
        RendererGuestModule.getGuestCode(tabId, frontRevision),
        RendererGuestModule.getGuestProfile(tabId, frontRevision),
      ])
        .then(([code, profileJson]) => {
          if (!mounted) return;
          setSource(code);
          setProfile(JSON.parse(profileJson));
        })
        .catch((e) => {
          attempts += 1;
          if (attempts >= MAX_PULL_ATTEMPTS) {
            if (mounted) setError(String(e));
          } else {
            setTimeout(pull, PULL_INTERVAL_MS);
          }
        });
    };
    pull();
    return () => {
      mounted = false;
    };
  }, []);

  const verificationError = verification && !verification.ok
    ? `Capability manifest verification failed: ${verification.details.join(' ')}`
    : null;
  const displayError = error ?? verificationError;
  if (displayError) {
    return (
      <View style={styles.center}>
        <Text style={styles.errorText}>{displayError}</Text>
      </View>
    );
  }
  if (!source || !profile || !engineBundle) return <View style={styles.blank} />;
  return (
    <View
      style={styles.blank}
      onLayout={(event) => {
        const { x, y, width, height } = event.nativeEvent.layout;
        console.log(`[ActriumGuestHost] root layout ${x},${y} ${width}x${height}`);
      }}
    >
      <EngineView
        engine={engineBundle.engine}
        source={source}
        style={styles.blank}
        onLoad={() => console.log('[ActriumGuestHost] guest loaded')}
        onError={(e) => setError(String(e))}
        renderError={(e) => (
          <View style={styles.center}>
            <Text style={styles.errorText}>{String(e)}</Text>
          </View>
        )}
      />
    </View>
  );
}

const styles = StyleSheet.create({
  blank: { flex: 1, backgroundColor: '#000000' },
  center: {
    flex: 1,
    backgroundColor: '#000000',
    alignItems: 'center',
    justifyContent: 'center',
    padding: 24,
  },
  errorText: { color: '#FF453A', fontSize: 14, textAlign: 'center' },
});

AppRegistry.registerComponent('ActriumGuestHost', () => ActriumGuestHost);
