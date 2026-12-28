import {
  FRONT_CAPABILITIES,
  FRONT_CAPABILITY_DEFINITIONS,
  type FrontCapability,
  type FrontCapabilityDefinitions,
  type FrontCapabilityInput,
} from './capability-model';

export { FRONT_CAPABILITIES, type FrontCapability } from './capability-model';

export function capabilityModule(name: FrontCapability): string {
  return name.slice(0, name.lastIndexOf('.'));
}

export function capabilityMethod(name: FrontCapability): string {
  return name.slice(name.lastIndexOf('.') + 1);
}

// Module declarations cover every policy entry, including reserved methods.
// Only exact method names are valid grant keys.
const modules = new Map<string, FrontCapability[]>();
for (const name of FRONT_CAPABILITIES) {
  const module = capabilityModule(name);
  const methods = modules.get(module) ?? [];
  methods.push(name);
  modules.set(module, methods);
}

export function expandCapabilityName(name: string): FrontCapability[] {
  if (typeof name !== 'string') return [];
  if (Object.prototype.hasOwnProperty.call(FRONT_CAPABILITY_DEFINITIONS, name)) {
    return [name as FrontCapability];
  }
  return [...(modules.get(name) ?? [])];
}

export function capabilityAliases(): Record<string, FrontCapability[]> {
  return Object.fromEntries(Array.from(modules, ([name, methods]) => [name, [...methods]]));
}

export function expandCapabilitySet(
  values: Iterable<string>
): Set<FrontCapability> {
  const result = new Set<FrontCapability>();
  for (const value of values) {
    for (const capability of expandCapabilityName(value)) {
      result.add(capability);
    }
  }
  return result;
}

export function hasDeclaredCapability(
  declared: readonly string[],
  capability: string
): boolean {
  const requested = expandCapabilityName(capability);
  if (requested.length === 0) return false;
  const declaredSet = expandCapabilitySet(declared);
  return requested.some((name) => declaredSet.has(name));
}

/**
 * effective = declared ∩ host-supported ∩ audience ∩ grant ∩ platform ∩ session.
 * Parsing route names stays opaque; the result is the callable, method-level set.
 *
 * A throwing placeholder capability never enters the set: `definition.implemented`
 * is enforced here rather than trusting the caller to pass a narrow
 * `hostSupported`. `definitions` exists so policy tests can use a fixture;
 * production callers must leave it at the Host's real capability table.
 */
export function computeFrontCapabilities(
  input: FrontCapabilityInput,
  definitions: FrontCapabilityDefinitions = FRONT_CAPABILITY_DEFINITIONS
): FrontCapability[] {
  const supported = expandCapabilitySet(input.hostSupported);
  const session = expandCapabilitySet(input.session.allowedCapabilities);
  const activeSession = input.session.state === 'active';

  const result: FrontCapability[] = [];
  const seen = new Set<FrontCapability>();

  for (const declared of input.declared) {
    for (const capability of expandCapabilityName(declared)) {
      if (seen.has(capability)) continue;
      const definition = definitions[capability];
      if (!definition) continue;
      if (!definition.implemented) continue;
      if (!supported.has(capability)) continue;
      if (definition.audience === 'system' && input.audience !== 'system') continue;
      // Grants are persisted per canonical method. Never expand a module alias
      // here, otherwise a future method could inherit an older module grant.
      if (definition.requiresGrant !== 'none' && !input.grants.has(capability)) {
        continue;
      }
      if (definition.osPermission && !input.platform.has(definition.osPermission)) {
        continue;
      }
      if (!activeSession || !session.has(capability)) continue;
      seen.add(capability);
      result.push(capability);
    }
  }

  return result;
}
