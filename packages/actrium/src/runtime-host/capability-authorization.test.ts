import { describe, expect, test } from 'bun:test';

import {
  capabilitiesFromSnapshotJSON,
  CapabilityAccessError,
  CapabilityAuthorizer,
  effectiveCapabilities,
  evaluateCapabilityAccess,
  type CapabilityGrantStatus,
  type NativeCapabilitySnapshot,
} from './capability-authorization';
import {
  FRONT_CAPABILITY_DEFINITIONS,
  supportedCapabilities,
  type FrontCapabilityDefinitions,
} from './capability-model';

function snapshot(
  overrides: Partial<NativeCapabilitySnapshot> = {}
): NativeCapabilitySnapshot {
  return {
    schemaVersion: 1,
    revision: 1,
    subject: {
      publisher: 'actrium',
      program: 'counter',
      majorVersion: 1,
      packageDigest: 'sha256:test',
    },
    audience: 'third_party',
    declaredCapabilities: ['host:service', 'host:clipboard.writeText'],
    grants: { 'host:clipboard.writeText': 'prompt' },
    platform: {},
    session: {
      generation: 1,
      state: 'active',
      allowedCapabilities: ['host:service', 'host:clipboard.writeText'],
    },
    ...overrides,
  };
}

function withGrant(
  status: CapabilityGrantStatus
): NativeCapabilitySnapshot {
  return snapshot({ grants: { 'host:clipboard.writeText': status } });
}

const cameraDefinitions: FrontCapabilityDefinitions = {
  ...FRONT_CAPABILITY_DEFINITIONS,
  'host:camera.capturePhoto': {
    ...FRONT_CAPABILITY_DEFINITIONS['host:camera.capturePhoto'],
    implemented: true,
  },
};

describe('capability authorization snapshot', () => {
  test('effective set excludes prompt capabilities and includes no-grant methods', () => {
    expect(effectiveCapabilities(snapshot())).toEqual(['host:service.call', 'host:service.on']);
  });

  test('effective set accepts a granted method-level capability', () => {
    expect(effectiveCapabilities(withGrant('granted'))).toEqual([
      'host:service.call',
      'host:service.on',
      'host:clipboard.writeText',
    ]);
  });

  test('module grants do not cover future methods', () => {
    const result = evaluateCapabilityAccess(
      'host:clipboard.writeText',
      snapshot({ grants: { 'host:clipboard': 'granted' } })
    );
    expect(result).toEqual({
      allowed: false,
      capability: 'host:clipboard.writeText',
      code: 'permission_required',
    });
  });

  test('evaluate returns prompt, denied and restricted grant reasons', () => {
    expect(evaluateCapabilityAccess('host:clipboard.writeText', withGrant('prompt'))).toEqual({
      allowed: false,
      capability: 'host:clipboard.writeText',
      code: 'permission_required',
    });
    expect(evaluateCapabilityAccess('host:clipboard.writeText', withGrant('denied'))).toEqual({
      allowed: false,
      capability: 'host:clipboard.writeText',
      code: 'permission_denied',
    });
    expect(
      evaluateCapabilityAccess('host:clipboard.writeText', withGrant('restricted'))
    ).toEqual({
      allowed: false,
      capability: 'host:clipboard.writeText',
      code: 'permission_restricted',
    });
  });

  test('OS permissions are checked only for OS-backed capabilities', () => {
    const cameraSnapshot = snapshot({
      declaredCapabilities: ['host:camera.capturePhoto'],
      grants: { 'host:camera.capturePhoto': 'granted' },
      platform: { camera: 'prompt' },
      session: {
        generation: 1,
        state: 'active',
        allowedCapabilities: ['host:camera.capturePhoto'],
      },
    });
    const options = {
      definitions: cameraDefinitions,
      hostSupported: new Set(['host:camera.capturePhoto']),
    };

    expect(evaluateCapabilityAccess('host:camera.capturePhoto', cameraSnapshot, options)).toEqual({
      allowed: false,
      capability: 'host:camera.capturePhoto',
      code: 'platform_permission_required',
    });
    expect(
      evaluateCapabilityAccess(
        'host:camera.capturePhoto',
        { ...cameraSnapshot, platform: { camera: 'denied' } },
        options
      )
    ).toEqual({
      allowed: false,
      capability: 'host:camera.capturePhoto',
      code: 'platform_permission_denied',
    });
    expect(
      evaluateCapabilityAccess(
        'host:camera.capturePhoto',
        { ...cameraSnapshot, platform: { camera: 'granted' } },
        options
      )
    ).toEqual({ allowed: true, capability: 'host:camera.capturePhoto' });

    // clipboard has no OS permission and stays unaffected by an empty map
    expect(evaluateCapabilityAccess('host:clipboard.writeText', withGrant('granted'))).toEqual({
      allowed: true,
      capability: 'host:clipboard.writeText',
    });
  });

  test('session state and allowed set gate protected methods', () => {
    expect(
      evaluateCapabilityAccess(
        'host:clipboard.writeText',
        snapshot({
          grants: { 'host:clipboard.writeText': 'granted' },
          session: {
            generation: 1,
            state: 'detached',
            allowedCapabilities: ['host:clipboard.writeText'],
          },
        })
      )
    ).toEqual({
      allowed: false,
      capability: 'host:clipboard.writeText',
      code: 'session_detached',
    });

    expect(
      evaluateCapabilityAccess(
        'host:clipboard.writeText',
        snapshot({
          grants: { 'host:clipboard.writeText': 'granted' },
          session: {
            generation: 1,
            state: 'active',
            allowedCapabilities: ['host:service'],
          },
        })
      )
    ).toEqual({
      allowed: false,
      capability: 'host:clipboard.writeText',
      code: 'session_capability_denied',
    });
  });

  test('system capabilities require system audience', () => {
    const definitions: FrontCapabilityDefinitions = {
      ...FRONT_CAPABILITY_DEFINITIONS,
      'host:system-diagnostics.view': {
        ...FRONT_CAPABILITY_DEFINITIONS['host:system-diagnostics.view'],
        implemented: true,
      },
    };
    const systemSnapshot = snapshot({
      declaredCapabilities: ['host:system-diagnostics.view'],
      grants: { 'host:system-diagnostics.view': 'granted' },
      session: {
        generation: 1,
        state: 'active',
        allowedCapabilities: ['host:system-diagnostics.view'],
      },
    });
    expect(
      evaluateCapabilityAccess('host:system-diagnostics.view', systemSnapshot, {
        definitions,
        hostSupported: new Set(['host:system-diagnostics.view']),
      })
    ).toEqual({
      allowed: false,
      capability: 'host:system-diagnostics.view',
      code: 'capability_audience_denied',
    });
  });

  test('parses only valid snapshots', () => {
    expect(capabilitiesFromSnapshotJSON(JSON.stringify(snapshot()))).toEqual(
      snapshot()
    );
    expect(capabilitiesFromSnapshotJSON('{')).toBeNull();
    expect(
      capabilitiesFromSnapshotJSON(
        JSON.stringify({ ...snapshot(), schemaVersion: 2 })
      )
    ).toBeNull();
  });
});

describe('CapabilityAuthorizer', () => {
  test('authorizes immediately when the snapshot already allows the method', async () => {
    let requested = false;
    const authorizer = new CapabilityAuthorizer(withGrant('granted'), () => {
      requested = true;
    });
    await authorizer.authorize('host:clipboard.writeText');
    expect(requested).toBe(false);
  });

  test('rejects an asynchronous native prompt failure without waiting for a snapshot', async () => {
    const authorizer = new CapabilityAuthorizer(withGrant('prompt'), async () => {
      throw new Error('The ACTR tab is no longer active.');
    });
    const pending = authorizer.authorize('host:clipboard.writeText');
    try {
      await expect(pending).rejects.toThrow('The ACTR tab is no longer active.');
    } finally {
      authorizer.dispose();
    }
  });

  test('requests a grant and resolves after a newer snapshot', async () => {
    const requested: string[] = [];
    const authorizer = new CapabilityAuthorizer(withGrant('prompt'), (capability) => {
      requested.push(capability);
    });
    const pending = authorizer.authorize('host:clipboard.writeText');
    expect(requested).toEqual(['host:clipboard.writeText']);
    authorizer.update({ ...withGrant('granted'), revision: 2 });
    await expect(pending).resolves.toBeUndefined();
  });

  test('rejects after a newer denied snapshot', async () => {
    const authorizer = new CapabilityAuthorizer(withGrant('prompt'), () => {});
    const pending = authorizer.authorize('host:clipboard.writeText');
    authorizer.update({ ...withGrant('denied'), revision: 2 });
    await expect(pending).rejects.toMatchObject({
      code: 'permission_denied',
    } satisfies Partial<CapabilityAccessError>);
  });

  test('notifies long-lived subscribers when a newer snapshot revokes access', () => {
    const authorizer = new CapabilityAuthorizer(snapshot(), () => {});
    let revoked = 0;
    const stop = authorizer.onRevoked('host:service.on', () => { revoked += 1; });
    authorizer.update({
      ...snapshot(),
      revision: 2,
      session: { generation: 1, state: 'active', allowedCapabilities: ['host:service.call'] },
    });
    expect(revoked).toBe(1);
    stop();
    authorizer.dispose();
    expect(revoked).toBe(1);
  });

  test('dispose rejects pending grants', async () => {
    const authorizer = new CapabilityAuthorizer(withGrant('prompt'), () => {});
    const pending = authorizer.authorize('host:clipboard.writeText');
    authorizer.dispose();
    await expect(pending).rejects.toMatchObject({
      code: 'session_detached',
    } satisfies Partial<CapabilityAccessError>);
  });

  test('rejects new grants after dispose', async () => {
    const authorizer = new CapabilityAuthorizer(withGrant('prompt'), () => {});
    authorizer.dispose();
    await expect(authorizer.authorize('host:clipboard.writeText')).rejects.toMatchObject({
      code: 'session_detached',
    } satisfies Partial<CapabilityAccessError>);
  });

  test('ignores snapshots that arrive after dispose', async () => {
    const authorizer = new CapabilityAuthorizer(withGrant('prompt'), () => {});
    const pending = authorizer.authorize('host:clipboard.writeText');
    authorizer.dispose();
    authorizer.update({ ...withGrant('granted'), revision: 2 });
    await expect(pending).rejects.toMatchObject({
      code: 'session_detached',
    } satisfies Partial<CapabilityAccessError>);
  });

  test('resolves every waiter on the same capability at once', async () => {
    const authorizer = new CapabilityAuthorizer(withGrant('prompt'), () => {});
    const first = authorizer.authorize('host:clipboard.writeText');
    const second = authorizer.authorize('host:clipboard.writeText');
    authorizer.update({ ...withGrant('granted'), revision: 2 });
    await expect(Promise.all([first, second])).resolves.toEqual([
      undefined,
      undefined,
    ]);
  });

  test('ignores revisions that are not newer', async () => {
    const authorizer = new CapabilityAuthorizer(withGrant('prompt'), () => {});
    let settled = false;
    const pending = authorizer
      .authorize('host:clipboard.writeText')
      .then(() => {
        settled = true;
      });
    authorizer.update({ ...withGrant('granted'), revision: 1 });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(settled).toBe(false);

    authorizer.update({ ...withGrant('granted'), revision: 2 });
    await pending;
    expect(settled).toBe(true);
  });

  test('keeps waiters pending while the capability stays unresolved', async () => {
    const authorizer = new CapabilityAuthorizer(withGrant('prompt'), () => {});
    let settled = false;
    const pending = authorizer
      .authorize('host:clipboard.writeText')
      .then(() => {
        settled = true;
      });
    authorizer.update({ ...withGrant('prompt'), revision: 2 });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(settled).toBe(false);

    authorizer.update({ ...withGrant('granted'), revision: 3 });
    await pending;
    expect(settled).toBe(true);
  });

  test('rejects stale grants when the subject changes at the same revision', async () => {
    const authorizer = new CapabilityAuthorizer(withGrant('granted'), () => {});
    authorizer.update({
      ...withGrant('denied'),
      revision: 1,
      subject: {
        publisher: 'actrium',
        program: 'other-program',
        majorVersion: 1,
        packageDigest: 'sha256:other',
      },
    });

    await expect(
      authorizer.authorize('host:clipboard.writeText')
    ).rejects.toMatchObject({
      code: 'permission_denied',
    } satisfies Partial<CapabilityAccessError>);
  });

  test('rejects pending waiters when the subject changes', async () => {
    const authorizer = new CapabilityAuthorizer(withGrant('prompt'), () => {});
    const pending = authorizer.authorize('host:clipboard.writeText');
    authorizer.update({
      ...withGrant('prompt'),
      subject: {
        publisher: 'actrium',
        program: 'other-program',
        majorVersion: 1,
        packageDigest: 'sha256:other',
      },
    });

    await expect(pending).rejects.toMatchObject({
      code: 'session_detached',
    } satisfies Partial<CapabilityAccessError>);
  });
});


test('platform support limits calls before any prompt, independently of module grants', async () => {
  for (const platform of ['macos', 'windows', 'android', 'ios'] as const) {
    const supported = supportedCapabilities(platform);
    const modules = ['host:tab', 'host:speech', 'host:tts', 'host:fs', 'host:file-storage'];
    const state = snapshot({
      declaredCapabilities: modules,
      session: { generation: 1, state: 'active', allowedCapabilities: modules },
    });
    const prompts: string[] = [];
    const auth = new CapabilityAuthorizer(state, name => { prompts.push(name); }, supported);
    const title = auth.authorize('host:tab.setTitle');
    if (platform === 'ios') await expect(title).rejects.toMatchObject({ code: 'capability_not_implemented' });
    else await title;
    await auth.authorize('host:tab.setActiveTopology');
    for (const method of ['host:file-storage.get', 'host:file-storage.save', 'host:file-storage.remove'] as const) {
      await auth.authorize(method);
    }
    for (const method of ['host:fs.write', 'host:fs.edit'] as const) {
      if (platform === 'macos' || platform === 'windows') await auth.authorize(method);
      else await expect(auth.authorize(method)).rejects.toMatchObject({ code: 'capability_not_implemented' });
    }
    if (platform === 'windows') {
      await expect(auth.authorize('host:speech.recognize')).rejects.toMatchObject({ code: 'capability_not_implemented' });
      await expect(auth.authorize('host:tts.speak')).rejects.toMatchObject({ code: 'capability_not_implemented' });
    } else {
      expect(supported.has('host:speech.recognize')).toBe(true);
      expect(supported.has('host:tts.speak')).toBe(true);
    }
    expect(prompts).toEqual([]);
    auth.dispose();
  }
});

test('workspace and picker grants do not authorize writes to an original file', () => {
  const capability = 'host:file-reference.write';
  const declared = ['host:fs', 'host:file-import'];
  const prior = snapshot({
    declaredCapabilities: declared, grants: { 'host:file-import.pick': 'granted' },
    session: { generation: 1, state: 'active', allowedCapabilities: [...declared, capability] },
  });
  expect(evaluateCapabilityAccess(capability, prior)).toMatchObject({ code: 'capability_not_declared' });
  const current = { ...prior, declaredCapabilities: [...declared, capability] };
  expect(evaluateCapabilityAccess(capability, current)).toMatchObject({ code: 'permission_required' });
  for (const status of ['granted', 'denied'] as const) {
    const access = { ...current, grants: { ...current.grants, [capability]: status } };
    expect(evaluateCapabilityAccess(capability, access).allowed).toBe(status === 'granted');
    expect(evaluateCapabilityAccess('host:fs.edit', access).allowed).toBe(true);
  }
});
