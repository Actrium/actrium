/**
 * ActriumGuestHost — the RN root component running inside :rendererN processes.
 *
 * The host process verifies the .actr package (four-layer funnel), ships the
 * bytes over Binder, and the renderer extracts guest.bundle.js into
 * RendererGuestModule. This component pulls that verified source and renders
 * it through keel's sandboxed EngineView.
 */
import React, { useEffect, useMemo, useState } from 'react';
import { AppRegistry, NativeModules, StyleSheet, Text, View } from 'react-native';
import { Engine } from 'keel';
import { defineKeelContract, implementHostModules, rpc } from 'keel/contract';
import { DefaultComponents, EngineView } from 'keel/host/preset';
import { readV1Linkage } from 'keel/v1';

const { RendererGuestModule, KeelSandboxNative } = NativeModules;

// Android does not auto-install the sandbox JSI globals (unlike the iOS
// constructor swizzle). KeelSandboxNativeModule.initialize() explicitly
// expects the JS entry point to call installEngine(), which injects the
// selected sandbox's JSI global into this runtime. It is a blocking synchronous
// method, so the global exists before any Engine is constructed. Safe to call
// again if the bundle reloads.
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

const MAX_PULL_ATTEMPTS = 20;
const PULL_INTERVAL_MS = 300;

/** Minimal debug capabilities for rendering the bundled ds-demo smoke test.
 *  The fixed-route echo service mirrors its protobuf payload, which is exactly
 *  EchoService's contract. Other capabilities stay explicit and fail when an
 *  unsupported method is actually invoked; the production capability broker
 *  will replace this debug adapter. */
function createDebugHostCapabilities(source) {
  const linkage = readV1Linkage(source);
  const moduleSpecs = {};
  const implementations = {};

  for (const [moduleId, exportName] of linkage.links) {
    if (!moduleId.startsWith('host:') || !exportName) continue;
    moduleSpecs[moduleId] ??= {};
    implementations[moduleId] ??= {};
    moduleSpecs[moduleId][exportName] = rpc();

    if (moduleId.startsWith('host:service/') && exportName === 'call') {
      implementations[moduleId][exportName] = async (input) => ({
        payloadBase64: input?.payloadBase64 ?? '',
      });
    } else if (moduleId === 'host:tab' && exportName === 'setTitle') {
      implementations[moduleId][exportName] = async (input) => {
        console.log(`[ActriumGuestHost] debug guest title: ${input?.title ?? ''}`);
      };
    } else if (moduleId === 'host:file-export' && exportName === 'save') {
      implementations[moduleId][exportName] = async (input) => {
        console.log(`[ActriumGuestHost] debug guest export: ${input?.name ?? ''}`);
        return { uri: 'debug://local-guest-export' };
      };
    } else {
      implementations[moduleId][exportName] = async () => {
        throw new Error(`Debug host method not implemented: ${moduleId}.${exportName}`);
      };
    }
  }

  const contract = defineKeelContract({
    version: '1',
    hostModules: moduleSpecs,
    guestExports: {},
  });
  return { contract, hostModules: implementHostModules(contract, implementations) };
}

// The generic preset intentionally has no demo-specific controls. These small
// placeholders keep the smoke-test layout visible without pretending to be the
// final Menu/Select/Svg host implementations.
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

function SmokeTestSvg({ width = 0, height = 0, style }) {
  return <View style={[{ width, height }, style]} />;
}

function ActriumGuestHost() {
  const [source, setSource] = useState(null);
  const [error, setError] = useState(null);

  const engine = useMemo(() => {
    if (!source) return null;
    const capabilities = createDebugHostCapabilities(source);
    // QuickJS is keel's cross-platform native backend. Explicit selection keeps
    // DefaultProvider from choosing Hermes merely because both JSI bindings were
    // installed by a previous bundle version.
    const nextEngine = new Engine({
      sandbox: 'quickjs',
      debug: __DEV__,
      ...capabilities,
    });
    nextEngine.register({
      ...DefaultComponents,
      Menu: SmokeTestMenu,
      Select: SmokeTestSelect,
      Svg: SmokeTestSvg,
    });
    return nextEngine;
  }, [source]);

  useEffect(() => {
    let mounted = true;
    let attempts = 0;

    const pull = () => {
      if (!mounted || !RendererGuestModule) return;
      RendererGuestModule.getGuestCode()
        .then((code) => {
          if (mounted) setSource(code);
        })
        .catch((e) => {
          attempts += 1;
          if (attempts >= MAX_PULL_ATTEMPTS) {
            if (mounted) setError(String(e));
          } else {
            // loadPackage may land after the RN bundle is up; poll briefly.
            setTimeout(pull, PULL_INTERVAL_MS);
          }
        });
    };
    pull();
    return () => {
      mounted = false;
    };
  }, []);

  if (error) {
    return (
      <View style={styles.center}>
        <Text style={styles.errorText}>{error}</Text>
      </View>
    );
  }
  if (!source || !engine) {
    return <View style={styles.blank} />;
  }
  return (
    <View
      style={styles.blank}
      onLayout={(event) => {
        const { x, y, width, height } = event.nativeEvent.layout;
        console.log(`[ActriumGuestHost] root layout ${x},${y} ${width}x${height}`);
      }}
    >
      <EngineView
        engine={engine}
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
