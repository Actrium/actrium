import { useEffect, useState } from "react";
import { poolPackageLabels as labels } from "../lib/pool-package-labels";
import { ManagementDialog } from "../components/ui/ManagementDialog";
import { managementButton } from "../components/ui/ManagementControls";
import { api, type AspInventory, type PackageProbe } from "../lib/api";

export function PoolPackageDialog({ pools, onClose, onRegistered }: {
  pools: AspInventory["pools"];
  onClose: () => void;
  onRegistered: () => void;
}) {
  const available = pools.filter(p => p.backend === "vm" && p.online && p.enabled && p.profiles.includes("actr.container/1"));
  const [pool, setPool] = useState(available[0]?.id ?? "");
  const [filename, setFilename] = useState("");
  const [id, setId] = useState("");
  const [result, setResult] = useState<PackageProbe | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const pending = Boolean(id && !result);

  function clear() {
    setId(""); setResult(null); setError("");
  }

  useEffect(() => {
    if (!id || !pending) return;
    const controller = new AbortController();
    let timer: number;
    async function poll() {
      try {
        const value = await api.packageProbe(id, controller.signal);
        if (controller.signal.aborted) return;
        if (value) setResult(value);
        else timer = window.setTimeout(poll, 3000);
      } catch (err) {
        if (!controller.signal.aborted) {
          setId("");
          setError(err instanceof Error ? err.message : labels.verifyError);
        }
      }
    }
    void poll();
    return () => { controller.abort(); window.clearTimeout(timer); };
  }, [id, pending]);

  async function submit() {
    if (busy || pending) return;
    setError("");
    setBusy(true);
    try {
      if (result) {
        await api.registerPoolPackage(id);
        onRegistered();
      } else {
        setId((await api.inspectPoolPackage(pool, filename)).id);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : labels.registerError);
    } finally {
      setBusy(false);
    }
  }

  return (
    <ManagementDialog title={labels.title} busy={busy} onClose={onClose}>
      <form className="space-y-4 text-sm text-gray-700" onSubmit={event => { event.preventDefault(); void submit(); }}>
        <label className="grid gap-2 font-medium">
          {labels.target}
          <select required disabled={busy} value={pool} onChange={e => { clear(); setPool(e.target.value); }} className="rounded-lg border border-gray-300 p-2 font-normal">
            {!available.length && <option value="">{labels.noPools}</option>}
            {available.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}
          </select>
        </label>
        <label className="grid gap-2 font-medium">
          {labels.file}
          <span className="flex flex-wrap items-center gap-2 font-mono font-normal">
            <span className="text-gray-500">/data/actr/packages/</span>
            <input required disabled={busy} value={filename} maxLength={255} placeholder="qwen3-32b.actr"
              className="min-w-0 flex-1 rounded-lg border border-gray-300 p-2"
              onChange={e => { clear(); setFilename(e.target.value); }} />
          </span>
        </label>
        <p className="text-gray-500">{labels.description}</p>
        {pending && <p role="status">{labels.pending}</p>}
        {result && <div role="status" className="space-y-1 rounded-lg bg-green-50 p-3 text-green-900">
          <strong className="break-all">{result.artifact.actor_type}</strong>
          <p>{labels.verified} · {result.size.toLocaleString()} {labels.bytes}</p>
          <p className="break-all font-mono text-xs">SHA-256 {result.artifact.sha256}</p>
        </div>}
        {error && <p role="alert" className="text-red-700">{error}</p>}
        <div className="flex justify-end gap-2">
          <button type="button" disabled={busy} onClick={onClose} className={managementButton.secondary}>{labels.cancel}</button>
          <button type="submit" disabled={busy || pending || !pool || !filename} className={managementButton.primary}>{result ? labels.confirm : labels.verify}</button>
        </div>
      </form>
    </ManagementDialog>
  );
}
