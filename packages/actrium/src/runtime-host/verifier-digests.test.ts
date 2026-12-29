import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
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
    host.workload_profile, host.catalog_digest,
  ].join('\0');
  policy.host_catalogs.reverse();
  policy.host_catalogs.sort((a: Record<string, string>, b: Record<string, string>) =>
    Buffer.compare(Buffer.from(key(a)), Buffer.from(key(b))));
  expect(hash('actrium/actr-precheck-policy/1', policy))
    .toBe('ca46f2ea4d74d97e9d58b3ca81f60f780c42d426c0f6d9cc690f8f4023778006');
});

test('Bundled Keel catalogs match each client generator and its risk policy', () => {
  const generator = fileURLToPath(new URL('../../scripts/generate-host-capability-catalog.cjs', import.meta.url));
  const rules = JSON.parse(readFileSync(new URL(
    '../../../../crates/loran-platform/verifier/v1/rules.json', import.meta.url,
  ), 'utf8'));
  for (const [platform, name] of [
    ['macos', 'keel-macos-reference-host'], ['windows', 'keel-windows-reference-host'],
    ['android', 'keel-host'], ['ios', 'keel-ios-host'],
  ]) {
    const manifest = JSON.parse(readFileSync(new URL(
      `../../../../crates/loran-platform/verifier/v1/${name}.json`, import.meta.url,
    ), 'utf8'));
    const catalog = JSON.parse(execFileSync('node', [generator, `--${platform}`], { encoding: 'utf8' }));
    expect(catalog.capabilities['host:tab.setActiveTopology']).toBe(true);
    const desktop = platform === 'macos' || platform === 'windows';
    for (const method of ['host:fs.write', 'host:fs.edit']) {
      expect(catalog.capabilities[method]).toBe(desktop);
    }
    expect(catalog.capabilities['host:file-reference.write']).toBe(desktop ? true : undefined);
    expect(manifest).toEqual({ workload_profile: 'keel.guest/1', catalog });
    const digest = hash('actrium/host-catalog/1', [manifest.workload_profile, catalog]);
    const rule = rules.host_catalogs.find((entry: { catalog_digest: string }) => entry.catalog_digest === digest);
    expect(rule).toBeDefined();
    expect(rule.capability_classes['host:tab.setActiveTopology']).toBe('NO_EGRESS');
    const editing = desktop ? 'NO_EGRESS' : 'UNIMPLEMENTED_HOST_CAPABILITY';
    expect(rule.capability_classes['host:fs.write']).toBe(editing);
    expect(rule.capability_classes['host:fs.edit']).toBe(editing);
    expect(rule.capability_classes['host:file-storage.get']).toBe('NO_EGRESS');
    expect(rule.capability_classes['host:file-storage.remove']).toBe('NO_EGRESS');
    expect(rule.capability_classes['host:file-storage.save']).toBe('NO_EGRESS');
    for (const method of [
      'host:clipboard.writeText',
      'host:file-export.save',
      'host:file-import.openPreview',
      'host:local-storage.setItem',
      'host:local-storage.replaceItems',
    ]) {
      expect(rule.capability_classes[method]).toBe('NO_EGRESS');
    }
    const speech = platform === 'windows' ? 'UNIMPLEMENTED_HOST_CAPABILITY' : 'NO_EGRESS';
    expect(rule.capability_classes['host:speech.recognize']).toBe(speech);
    expect(rule.capability_classes['host:tts.speak']).toBe(speech);
    expect(rule.capability_classes['host:tab.setTitle']).toBe(
      platform === 'ios' ? 'UNIMPLEMENTED_HOST_CAPABILITY' : 'POSSIBLE_EGRESS',
    );
    expect(Object.keys(rule.capability_classes).sort()).toEqual(Object.keys(catalog.capabilities).sort());
    for (const [method, available] of Object.entries(catalog.capabilities)) {
      expect(rule.capability_classes[method] === 'UNIMPLEMENTED_HOST_CAPABILITY').toBe(!available);
    }
  }
});

test('the bundled policy covers old and new desktop catalogs and classifies original writes as possible egress', () => {
  const base = new URL('../../../../crates/loran-platform/verifier/v1/', import.meta.url);
  const load = (name: string) => JSON.parse(readFileSync(new URL(name + '.json', base), 'utf8'));
  const rules = load('rules').host_catalogs;
  for (const name of ['keel-macos-host', 'keel-macos-reference-host', 'keel-windows-host', 'keel-windows-reference-host']) {
    const { workload_profile, catalog } = load(name);
    const digest = hash('actrium/host-catalog/1', [workload_profile, catalog]);
    const rule = rules.find((item: { catalog_digest: string }) => item.catalog_digest === digest);
    expect(rule?.workload_profile).toBe(workload_profile);
    expect(Object.keys(rule.capability_classes).sort()).toEqual(Object.keys(catalog.capabilities).sort());
    if (name.endsWith('-reference-host')) {
      expect(rule.capability_classes['host:file-reference.write']).toBe('POSSIBLE_EGRESS');
    }
  }
});
