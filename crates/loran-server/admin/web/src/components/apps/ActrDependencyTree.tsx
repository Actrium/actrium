import { useLayoutEffect, useRef, useState, type Dispatch, type SetStateAction } from "react";
import type { PackageSelection } from "../../lib/api";
import { dependencyForest, packageBindings, reaches, type DependencyNode } from "./dependencyGraph";

const field = "w-full min-w-0 rounded-md border border-gray-300 bg-white px-2 py-1 text-sm";
const action = "rounded px-1.5 py-1 text-xs font-medium text-blue-700 hover:bg-blue-50 disabled:opacity-50";
const row = "grid min-w-0 grid-cols-[minmax(0,1fr)_minmax(0,1fr)] items-center gap-2 rounded-md border border-slate-200 bg-white p-1.5 sm:grid-cols-[minmax(0,1.3fr)_minmax(0,1fr)_auto]";
const controls = "col-span-2 flex flex-wrap items-center justify-end gap-1 sm:col-span-1";

export function ActrDependencyTree({ selection, setSelection, disabled }: {
  selection: PackageSelection;
  setSelection: Dispatch<SetStateAction<PackageSelection>>;
  disabled: boolean;
}) {
  const [folded, setFolded] = useState(new Set<string>());
  const [adding, setAdding] = useState<{ caller: string; alias: string; target: string }>();
  const [status, setStatus] = useState("");
  const rows = useRef(new Map<string, HTMLDivElement>());
  const addTarget = useRef<HTMLSelectElement>(null);
  const pendingFocus = useRef<string | null>(null);
  const { primary_package: main, front_package: front, packages } = selection;
  const refs = [main, ...Object.keys(packages).filter((ref) => ref !== main && ref !== front)]
    .filter((ref) => Boolean(packages[ref].type));
  const name = (ref: string) => packages[ref].type.split("/").pop() || ref;
  const bindings = packageBindings(selection);
  const { roots, paths } = dependencyForest(refs, bindings);
  const targets = (caller: string) => refs.filter((ref) => !reaches(ref, caller, bindings));

  useLayoutEffect(() => {
    if (!pendingFocus.current) return;
    const original = rows.current.get(pendingFocus.current);
    pendingFocus.current = null;
    original?.scrollIntoView({ block: "nearest" });
    original?.focus({ preventScroll: true });
  }, [folded]);

  useLayoutEffect(() => { if (adding?.caller) addTarget.current?.focus(); }, [adding?.caller]);

  function update(caller: string, alias: string, target?: string, nextAlias = alias) {
    setSelection((current) => {
      const pkg = current.packages[caller];
      const previous = pkg.dependencies ?? {};
      const dependencies: [string, string][] = [];
      for (const [key, value] of Object.entries(previous)) {
        if (key !== alias) dependencies.push([key, value]);
        else if (target !== undefined) dependencies.push([nextAlias, target]);
      }
      if (target !== undefined && !Object.prototype.hasOwnProperty.call(previous, alias)) dependencies.push([nextAlias, target]);
      return { ...current, packages: { ...current.packages, [caller]: { ...pkg, dependencies: Object.fromEntries(dependencies) } } };
    });
  }

  function focusOriginal(ref: string) {
    const ancestors = paths.get(ref) ?? [];
    pendingFocus.current = ref;
    setFolded((current) => new Set([...current].filter((id) => !ancestors.includes(id))));
  }

  function addDependency(caller: string) {
    if (!targets(caller).length) { setStatus("Add an eligible actr package first."); return; }
    setStatus("");
    setAdding({ caller, alias: "", target: "" });
    setFolded((current) => new Set([...current].filter((id) => id !== caller)));
  }

  function options(caller: string, selected?: string) {
    const eligible = targets(caller);
    if (selected && !eligible.includes(selected)) eligible.push(selected);
    return eligible.map((ref) => <option key={ref} value={ref}>{name(ref)}</option>);
  }

  function addRow(caller: string) {
    if (adding?.caller !== caller) return null;
    const alias = adding.alias.trim();
    const duplicate = Object.prototype.hasOwnProperty.call(bindings(caller), alias);
    const canAdd = Boolean(alias && !duplicate && targets(caller).includes(adding.target));
    function confirm() {
      if (!adding || !canAdd) return;
      update(caller, alias, adding.target);
      setAdding(undefined);
      setStatus("");
    }
    return (
      <li className={row}>
        <select ref={addTarget} aria-label="Target actr" className={field} value={adding.target}
          onChange={(event) => setAdding({ ...adding, target: event.target.value })}>
          <option value="">Choose target actr</option>
          {options(caller)}
        </select>
        <input aria-label="Dependency alias" className={field} placeholder="Dependency alias" value={adding.alias}
          aria-invalid={duplicate}
          onChange={(event) => setAdding({ ...adding, alias: event.target.value })}
          onKeyDown={(event) => { if (event.key === "Enter") { event.preventDefault(); confirm(); } }} />
        <div className={controls}>
          <button className={action} type="button" disabled={!canAdd} onClick={confirm}>Add</button>
          <button className={action} type="button" onClick={() => setAdding(undefined)}>Cancel</button>
        </div>
        {duplicate && <p role="status" className="col-span-full px-1 text-xs text-red-700">This actr already uses that dependency alias.</p>}
      </li>
    );
  }

  function render(node: DependencyNode) {
    const { ref, incoming, shared, children } = node;
    const label = name(ref);
    const open = !folded.has(ref);
    const expandable = !shared && (children.length > 0 || adding?.caller === ref);
    return (
      <li key={incoming?.alias ?? ref} data-actr={ref} data-shared={shared}>
        <div tabIndex={shared ? undefined : -1} className={row + " focus:outline-2 focus:outline-blue-600"}
          ref={shared ? undefined : (element) => {
            if (element) rows.current.set(ref, element);
            else rows.current.delete(ref);
          }}>
          <div className="flex min-w-0 flex-wrap items-center gap-1">
            {expandable && (
              <button className={action} type="button" aria-expanded={open} aria-label={(open ? "Collapse " : "Expand ") + label + " dependencies"}
                onClick={() => setFolded((current) => {
                  const next = new Set(current);
                  if (next.has(ref)) next.delete(ref);
                  else next.add(ref);
                  return next;
                })}>{open ? "▾" : "▸"}</button>
            )}
            {incoming && !shared ? (
              <select aria-label="Target actr" className={field + " flex-1"} value={ref}
                onChange={(event) => update(incoming.caller, incoming.alias, event.target.value)}>
                {options(incoming.caller, ref)}
              </select>
            ) : <strong className="break-all text-sm">{label}</strong>}
            {(shared || ref === main) && <span className="rounded bg-blue-50 px-1.5 py-0.5 text-xs text-blue-800">{shared ? "Shared reference" : "Main actr"}</span>}
          </div>
          {incoming ? (
            <input aria-label="Dependency alias" className={field} defaultValue={incoming.alias}
              onKeyDown={(event) => { if (event.key === "Enter") { event.preventDefault(); event.currentTarget.blur(); } }}
              onBlur={(event) => {
                const input = event.currentTarget;
                const alias = input.value.trim();
                if (alias === incoming.alias) { input.value = alias; return; }
                if (!alias || Object.prototype.hasOwnProperty.call(bindings(incoming.caller), alias)) {
                  input.value = incoming.alias;
                  setStatus(alias ? "This actr already uses that dependency alias." : "Enter a dependency alias.");
                  return;
                }
                update(incoming.caller, incoming.alias, ref, alias);
                setStatus("");
              }} />
          ) : <span />}
          <div className={controls}>
            {shared ? (
              <button type="button" className={action} aria-label={"View " + label} onClick={() => focusOriginal(ref)}>View</button>
            ) : (
              <button type="button" className={action} aria-label={"Add dependency for " + label} onClick={() => addDependency(ref)}>+ Add dependency</button>
            )}
            {incoming && (
              <button type="button" className={action + " text-red-700"} aria-label={"Remove dependency " + incoming.alias}
                onClick={() => { update(incoming.caller, incoming.alias); setStatus(""); }}>×</button>
            )}
          </div>
        </div>
        {expandable && open && (
          <ul className="ml-1 mt-1.5 space-y-1.5 border-l border-blue-200 pl-2 sm:ml-2 sm:pl-3 [&>li]:relative [&>li]:before:absolute [&>li]:before:top-4 [&>li]:before:-left-2 [&>li]:before:w-2 [&>li]:before:border-t [&>li]:before:border-blue-200 sm:[&>li]:before:-left-3 sm:[&>li]:before:w-3">
            {children.map(render)}
            {addRow(ref)}
          </ul>
        )}
      </li>
    );
  }

  return (
    <fieldset disabled={disabled} className="min-w-0 space-y-2 rounded-lg border border-blue-100 bg-slate-50 p-3">
      <legend className="px-1 text-sm font-semibold text-gray-900">actr dependencies</legend>
      {roots.length > 0 && (
        <div className="grid grid-cols-2 gap-2 px-2 text-xs font-medium text-gray-600 sm:grid-cols-[1.3fr_1fr_6rem]">
          <span>actr</span>
          <span>Dependency alias</span>
        </div>
      )}
      <ul className="space-y-1.5">{roots.map(render)}</ul>
      <p className="text-xs text-gray-500">
        {roots.length ? "Use the dependency aliases declared by the caller’s actr package." : "Select the actr packages you want to connect."}
      </p>
      {status && <p role="status" className="text-xs text-red-700">{status}</p>}
    </fieldset>
  );
}
