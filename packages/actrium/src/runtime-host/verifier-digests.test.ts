import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { expect, test } from 'bun:test';

// Independent JCS encoding on the JavaScript side. These vectors are shared
// with the Rust protocol tests, including empty and absent optional fields.
function jcs(value: unknown): string {
  if (Array.isArray(value)) return '[' + value.map(jcs).join(',') + ']';
  if (value && typeof value === 'object') {
    const map = value as Record<string, unknown>;
    return '{' + Object.keys(map).sort().map(key => JSON.stringify(key) + ':' + jcs(map[key])).join(',') + '}';
  }
  return JSON.stringify(value);
}

function hash(tag: string, payload: unknown) {
  return createHash('sha256').update(jcs([tag, payload])).digest('hex');
}

function fixture(name: string) {
  return JSON.parse(readFileSync(new URL(
    '../../../../crates/actr-protocol/tests/fixtures/verifier-' + name + '-v1.json', import.meta.url,
  ), 'utf8'));
}

test('Actr state digest matches the Rust V1 vector', () => {
  const state = fixture('state');
  const digest = hash('actrium/actr-state/1', [
    state.layout_version, state.actr_id, state.principal_id, state.revision,
    hash('actrium/state/package/1', state.workload),
    hash('actrium/state/instance/1', {}),
    hash('actrium/state/capabilities/1', state.capabilities),
    hash('actrium/state/host/1', state.host),
  ]);
  expect(digest).toBe('d14a57863bfc79657d6f6d793d188eece2708c5d89389d61840bd17d87cbcf67');
});

test('Realm policy digest matches the Rust V1 vector after Host ordering', () => {
  const policy = fixture('policy');
  const key = (host: Record<string, string>) => [
    host.workload_profile, host.host_build_digest, host.catalog_digest,
  ].join('\0');
  policy.host_catalogs.reverse();
  policy.host_catalogs.sort((a: Record<string, string>, b: Record<string, string>) =>
    Buffer.compare(Buffer.from(key(a)), Buffer.from(key(b))));
  expect(hash('actrium/actr-precheck-policy/1', policy))
    .toBe('32cc5b1aeac18435733d776a71fe6ac9c0c0883cfec051cdf4c32fb82f5696b9');
});
