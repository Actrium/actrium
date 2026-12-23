import { useEffect, useState } from "react";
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
          setError(err instanceof Error ? err.message : "校验失败");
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
      setError(err instanceof Error ? err.message : "登记失败");
    } finally {
      setBusy(false);
    }
  }

  return (
    <ManagementDialog title="登记本地 actr 包" busy={busy} onClose={onClose}>
      <form className="space-y-4 text-sm text-gray-700" onSubmit={event => { event.preventDefault(); void submit(); }}>
        <label className="grid gap-2 font-medium">
          目标资源池
          <select required disabled={busy} value={pool} onChange={e => { clear(); setPool(e.target.value); }} className="rounded-lg border border-gray-300 p-2 font-normal">
            {!available.length && <option value="">暂无在线的 OCI 虚拟机资源池</option>}
            {available.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}
          </select>
        </label>
        <label className="grid gap-2 font-medium">
          本地文件
          <span className="flex flex-wrap items-center gap-2 font-mono font-normal">
            <span className="text-gray-500">/data/actr/packages/</span>
            <input required disabled={busy} value={filename} maxLength={255} placeholder="qwen3-32b.actr"
              className="min-w-0 flex-1 rounded-lg border border-gray-300 p-2"
              onChange={e => { clear(); setFilename(e.target.value); }} />
          </span>
        </label>
        <p className="text-gray-500">仅登记已签名的 OCI 包元数据。启动时复核本地文件，失败时不下载。</p>
        {pending && <p role="status">正在等待目标 Agent 校验，请保持窗口打开。大包可能需要几分钟。</p>}
        {result && <div role="status" className="space-y-1 rounded-lg bg-green-50 p-3 text-green-900">
          <strong className="break-all">{result.artifact.actor_type}</strong>
          <p>签名和摘要已校验 · {result.size.toLocaleString()} bytes</p>
          <p className="break-all font-mono text-xs">SHA-256 {result.artifact.sha256}</p>
        </div>}
        {error && <p role="alert" className="text-red-700">{error}</p>}
        <div className="flex justify-end gap-2">
          <button type="button" disabled={busy} onClick={onClose} className={managementButton.secondary}>取消</button>
          <button type="submit" disabled={busy || pending || !pool || !filename} className={managementButton.primary}>{result ? "确认登记" : "校验文件"}</button>
        </div>
      </form>
    </ManagementDialog>
  );
}
