import { describe, expect, test } from 'bun:test';
import {
  expandCapabilityName,
  hasDeclaredCapability,
} from './capabilities';

describe('Front capability mapping', () => {
  test('expands method-level capability names', () => {
    expect(expandCapabilityName('host:service.call')).toEqual(['host:service.call']);
    expect(expandCapabilityName('host:clipboard.writeText')).toEqual([
      'host:clipboard.writeText',
    ]);
    expect(expandCapabilityName('host:net.request')).toEqual([
      'host:net.request',
    ]);
  });

  test('expands a module shorthand to every pre-existing method', () => {
    expect(expandCapabilityName('host:service')).toEqual([
      'host:service.call',
      'host:service.tell',
      'host:service.on',
    ]);
    expect(expandCapabilityName('host:clipboard')).toEqual([
      'host:clipboard.writeText',
    ]);
    expect(expandCapabilityName('host:notifications')).toEqual([
      'host:notifications.show',
    ]);
  });

  test('rejects removed names and noncanonical module spellings', () => {
    for (const name of ['service', 'actr.call', 'service.call', 'service.on', 'service.tell',
      'host:clipboard.write', 'system:diagnostics', 'system:diagnostics.view', 'clipboard', 'toString']) {
      expect(expandCapabilityName(name)).toEqual([]);
    }
  });

  test('does not treat ui.render as a Front capability', () => {
    expect(expandCapabilityName('ui.render')).toEqual([]);
    expect(expandCapabilityName('unknown:thing')).toEqual([]);
  });

  test('detects declared capabilities through method and module forms', () => {
    expect(hasDeclaredCapability(['actr.call'], 'host:service')).toBe(false);
    expect(hasDeclaredCapability(['host:service'], 'host:service.call')).toBe(true);
    expect(hasDeclaredCapability(['host:service.call'], 'host:service')).toBe(true);
    expect(hasDeclaredCapability(['host:clipboard'], 'host:clipboard.writeText')).toBe(
      true
    );
    expect(
      hasDeclaredCapability(['host:clipboard.writeText'], 'host:clipboard')
    ).toBe(true);
    expect(hasDeclaredCapability(['ui.render'], 'host:service')).toBe(false);
    expect(hasDeclaredCapability([], 'host:service')).toBe(false);
    expect(hasDeclaredCapability(['host:service.on'], 'host:service.call')).toBe(false);
    expect(hasDeclaredCapability(['host:service.tell'], 'host:service.call')).toBe(false);
    expect(hasDeclaredCapability(['host:service.call'], 'host:service.call')).toBe(true);
  });
});
