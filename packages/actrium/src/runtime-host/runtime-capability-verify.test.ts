import { describe, expect, test } from 'bun:test';

import { verifyRuntimeCapabilityManifestJSON } from './runtime-capability-verify';

const validManifest = {
  schemaVersion: 1,
  keelApi: '1.0',
  guestEntry: 'workload/guest.js',
  imports: ['host:service', 'keel/guest', 'react', 'react/jsx-runtime'],
  hostModules: { service: { rpc: ['counter.increment'], events: [] } },
  components: ['ScrollView', 'Text', 'TextInput', 'View'],
};

function manifestJSON(overrides: Record<string, unknown> = {}): string {
  return JSON.stringify({ ...validManifest, ...overrides });
}

describe('runtime capability manifest verification', () => {
  test('accepts business service routes that match declarations', () => {
    expect(verifyRuntimeCapabilityManifestJSON(manifestJSON(), ['host:service'])).toEqual({
      ok: true,
      details: [],
    });
  });

  test('accepts the Realm Service reply-stream contract', () => {
    const result = verifyRuntimeCapabilityManifestJSON(
      manifestJSON({
        imports: ['host:service-stream'],
        hostModules: {
          'host:service-stream': { rpc: ['register', 'unregister'], events: ['onChunk'] },
        },
      }),
      ['host:service-stream.register', 'host:service-stream.unregister', 'host:service-stream.onChunk']
    );
    expect(result).toEqual({ ok: true, details: [] });
  });

  test('accepts the whole-file upload methods when the package declares them', () => {
    const result = verifyRuntimeCapabilityManifestJSON(
      manifestJSON({
        imports: ['host:service-stream'],
        hostModules: { 'host:service-stream': { rpc: ['send', 'closeUpload'] } },
      }),
      ['host:service-stream.send', 'host:service-stream.closeUpload']
    );
    expect(result).toEqual({ ok: true, details: [] });
  });

  test('accepts a stream module for uploads but rejects either method alone', () => {
    const usage = manifestJSON({
      imports: ['host:service-stream'],
      hostModules: { 'service-stream': { rpc: ['send', 'closeUpload'] } },
    });
    expect(verifyRuntimeCapabilityManifestJSON(usage, ['host:service-stream']).ok).toBe(true);
    for (const declaration of ['host:service-stream.send', 'host:service-stream.closeUpload']) {
      expect(verifyRuntimeCapabilityManifestJSON(usage, [declaration]).code).toBe('capability_mismatch');
    }
  });

  test('accepts an empty hostModules manifest', () => {
    const result = verifyRuntimeCapabilityManifestJSON(
      manifestJSON({ hostModules: {} }),
      ['host:service']
    );
    expect(result).toEqual({ ok: true, details: [] });
  });

  test('accepts the implemented clipboard method when it is declared', () => {
    const result = verifyRuntimeCapabilityManifestJSON(
      manifestJSON({
        imports: ['host:clipboard'],
        hostModules: { 'host:clipboard': { rpc: ['writeText'] } },
      }),
      ['host:clipboard.writeText']
    );
    expect(result).toEqual({ ok: true, details: [] });
  });

  test('rejects usage that is not declared by the package', () => {
    const result = verifyRuntimeCapabilityManifestJSON(manifestJSON(), []);
    expect(result.ok).toBe(false);
    expect(result.code).toBe('capability_mismatch');
    expect(result.details.join('\n')).toContain('not declared');
  });

  test('rejects a module without a real Host implementation', () => {
    const result = verifyRuntimeCapabilityManifestJSON(
      manifestJSON({
        imports: ['host:camera'],
        hostModules: { 'host:camera': { rpc: ['capturePhoto'] } },
      }),
      ['host:camera']
    );
    expect(result.ok).toBe(false);
    expect(result.code).toBe('unknown_capability');
  });

  test('rejects an unsupported host module import', () => {
    const result = verifyRuntimeCapabilityManifestJSON(
      manifestJSON({ imports: ['host:unknown'], hostModules: {} }),
      ['host:unknown']
    );
    expect(result.ok).toBe(false);
    expect(result.code).toBe('unknown_capability');
    expect(result.details.join('\n')).toContain('host:unknown');
  });

  test('rejects a non-host import the runtime cannot provide', () => {
    const result = verifyRuntimeCapabilityManifestJSON(
      manifestJSON({ imports: ['fs'], hostModules: {} }),
      ['host:service']
    );
    expect(result.ok).toBe(false);
    expect(result.code).toBe('unknown_capability');
    expect(result.details.join('\n')).toContain('fs');
  });

  test('accepts a service event when host:service.on is declared', () => {
    const result = verifyRuntimeCapabilityManifestJSON(
      manifestJSON({
        hostModules: {
          service: {
            rpc: ['counter.increment'],
            events: ['counter.changed'],
          },
        },
      }),
      ['host:service', 'host:service.on']
    );
    expect(result).toEqual({ ok: true, details: [] });
  });

  test('rejects a service event without the host:service.on capability', () => {
    const result = verifyRuntimeCapabilityManifestJSON(
      manifestJSON({
        hostModules: {
          service: {
            rpc: ['counter.increment'],
            events: ['counter.changed'],
          },
        },
      }),
      ['host:service.call']
    );
    expect(result.ok).toBe(false);
    expect(result.code).toBe('capability_mismatch');
    expect(result.details.join('\n')).toContain('host:service.on');
  });

  test('rejects a component outside the host allowlist', () => {
    const result = verifyRuntimeCapabilityManifestJSON(
      manifestJSON({ components: ['CustomThing'] }),
      ['host:service']
    );
    expect(result.ok).toBe(false);
    expect(result.code).toBe('component_not_allowed');
  });

  test('rejects an unsupported schema version', () => {
    const result = verifyRuntimeCapabilityManifestJSON(
      manifestJSON({ schemaVersion: 2 }),
      ['host:service']
    );
    expect(result.ok).toBe(false);
    expect(result.code).toBe('capability_mismatch');
    expect(result.details.join('\n')).toContain('schemaVersion');
  });

  test('rejects an empty manifest payload', () => {
    const result = verifyRuntimeCapabilityManifestJSON('', ['host:service']);
    expect(result.ok).toBe(false);
    expect(result.code).toBe('capability_mismatch');
  });

  test('returns a validation failure for malformed JSON', () => {
    const result = verifyRuntimeCapabilityManifestJSON('{not json', ['host:service']);
    expect(result.ok).toBe(false);
    expect(result.code).toBe('capability_mismatch');
    expect(result.details.join('\n')).toContain('Invalid capability manifest');
  });
});
