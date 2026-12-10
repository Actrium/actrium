import type { PackageSelection } from "../../lib/api";

export type Bindings = (ref: string) => Readonly<Record<string, string>>;
export const packageBindings = (selection: PackageSelection): Bindings => (ref) =>
  Object.prototype.hasOwnProperty.call(selection.packages, ref) ? selection.packages[ref].dependencies ?? {} : {};

export type DependencyNode = {
  ref: string;
  incoming?: { caller: string; alias: string };
  shared: boolean;
  children: DependencyNode[];
};

export function reaches(from: string, to: string, bindings: Bindings, visited = new Set<string>()): boolean {
  if (from === to) return true;
  if (visited.has(from)) return false;
  visited.add(from);
  return Object.values(bindings(from)).some((target) => reaches(target, to, bindings, visited));
}

export function dependencyForest(refs: string[], bindings: Bindings) {
  const allowed = new Set(refs);
  const targets = new Set(refs.flatMap((ref) => Object.values(bindings(ref))));
  const paths = new Map<string, string[]>();

  function visit(ref: string, ancestors: string[], incoming?: DependencyNode["incoming"]): DependencyNode {
    const node: DependencyNode = { ref, incoming, shared: paths.has(ref), children: [] };
    if (!node.shared) {
      paths.set(ref, ancestors);
      for (const [alias, target] of Object.entries(bindings(ref))) {
        if (allowed.has(target)) node.children.push(visit(target, [...ancestors, ref], { caller: ref, alias }));
      }
    }
    return node;
  }

  const roots: DependencyNode[] = [];
  // Display each actr once. Even a historical cyclic draft remains editable.
  for (const ref of [...refs.filter((ref) => !targets.has(ref)), ...refs]) {
    if (!paths.has(ref)) roots.push(visit(ref, []));
  }
  return { roots, paths };
}
