import { useEffect, useState, type FormEvent } from "react";
import { api } from "../lib/api";
import { managementButton, managementCard } from "../components/ui/ManagementControls";

type TokenInfo = { id: string; name: string; created_at: number; expires_at: number | null };

export function PublisherTokens() {
  const [tokens, setTokens] = useState<TokenInfo[]>([]);
  const [name, setName] = useState("");
  const [days, setDays] = useState("90");
  const [secret, setSecret] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  async function refresh() { setTokens(await api.listPublisherTokens()); }
  useEffect(() => { void refresh().catch((e) => setError((e as Error).message)); }, []);
  async function create(event: FormEvent) {
    event.preventDefault(); setBusy(true); setError(""); setSecret("");
    try { const result = await api.createPublisherToken(name, days ? Number(days) : null); setSecret(result.token); setName(""); await refresh(); }
    catch (e) { setError((e as Error).message); } finally { setBusy(false); }
  }
  async function revoke(id: string) {
    if (!window.confirm("Revoke this Publisher token? Existing consumers will lose access.")) return;
    setBusy(true); setError("");
    try { await api.revokePublisherToken(id); await refresh(); } catch (e) { setError((e as Error).message); } finally { setBusy(false); }
  }
  return <section className={managementCard + " space-y-4 p-5"}>
    <div><h2 className="font-semibold">Publisher access tokens</h2><p className="text-sm text-gray-600">Read-only access to published packages. Copy the token when created; it will not be shown again.</p></div>
    <form className="flex flex-wrap items-end gap-3 text-sm" onSubmit={(e) => void create(e)}>
      <label className="grid gap-1">Name<input className="rounded border px-3 py-2" required maxLength={128} value={name} onChange={(e) => setName(e.target.value)} /></label>
      <label className="grid gap-1">Expires in days<input className="rounded border px-3 py-2" type="number" min="1" max="3650" value={days} onChange={(e) => setDays(e.target.value)} placeholder="No expiration" /></label>
      <button className={managementButton.primary} disabled={busy}>Create token</button>
    </form>
    {secret && <div role="status" className="break-all rounded bg-amber-50 p-3 text-sm"><p>Copy this token now:</p><code>{secret}</code><button type="button" className={managementButton.secondary + " ml-2"} onClick={() => void navigator.clipboard.writeText(secret)}>Copy</button></div>}
    {error && <p role="alert" className="text-sm text-red-700">{error}</p>}
    {tokens.length > 0 && <ul className="divide-y text-sm">{tokens.map((token) => <li key={token.id} className="flex items-center justify-between gap-2 py-2"><span>{token.name} · {token.expires_at ? `Expires ${new Date(token.expires_at * 1000).toLocaleDateString()}` : "No expiration"}</span><button className={managementButton.secondary} disabled={busy} onClick={() => void revoke(token.id)}>Revoke</button></li>)}</ul>}
  </section>;
}
