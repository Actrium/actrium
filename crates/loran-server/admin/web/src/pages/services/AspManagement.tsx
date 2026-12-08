import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { api } from "../../lib/api";
import { formatAspResources } from "../../lib/asp-resources";
import { operationId } from "../../lib/utils";
import { managementButton, managementCard, managementCell, managementRow, ManagementTable } from "../../components/ui/ManagementControls";

const field = "w-full rounded-lg border border-gray-300 bg-white px-3 py-2 text-sm";

interface NodeResources {
  nodes: number;
  cpu_millis: number;
  memory_bytes: number;
}
interface Capacity extends NodeResources {
  backend: string;
  architecture: string;
  storage_bytes: number;
  storage_class: string | null;
  profiles: string[];
  kubernetes?: {
    architectures: Record<string, { nodes: number; ready: NodeResources }>;
    eligible: NodeResources;
  };
}
interface Pool {
  id: string;
  name: string;
  enabled: boolean;
  online: boolean;
  capacity: Capacity;
}
interface Publisher {
  id: string;
  name: string;
  url: string;
  key_id: string;
}
interface Release {
  type: string;
  sha256: string;
  profile: string;
}
interface Service {
  id: string;
  name: string;
  state: string;
  pool_id: string | null;
  lease_id: string | null;
  lease_until: number | null;
  realm: string | null;
  actr_id: string | null;
  application?: unknown;
  deployment: { open_join: boolean } | null;
  package: { name: string; profile: string; service: { actor_type: string }; front: { actor_type: string } | null; publisher_id: string | null };
}
interface Operation {
  id: string;
  service_id: string;
  action: string;
  phase: string;
  detail: string;
}
interface Dashboard {
  pools: Pool[];
  publishers: Publisher[];
  packages: Record<string, { name: string; profile: string }>;
  services: Service[];
  operations: Operation[];
}

function size(bytes: number) {
  return (bytes / 1024 ** 3).toLocaleString(undefined, { maximumFractionDigits: 2 }) + " GiB";
}

function poolSummary(pool: Pool) {
  const cluster = pool.capacity.kubernetes;
  if (!cluster) return pool.capacity.backend === "kubernetes" ? "Awaiting inventory" : "Linux VM";
  const groups = Object.values(cluster.architectures);
  const total = groups.reduce((sum, group) => sum + group.nodes, 0);
  const ready = groups.reduce((sum, group) => sum + group.ready.nodes, 0);
  return `${pool.online ? "" : "Last report · "}${ready} / ${total} Ready nodes`;
}

export function AspManagement() {
  const [dashboard, setDashboard] = useState<Dashboard | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [invitation, setInvitation] = useState("");
  const [selectedPool, setSelectedPool] = useState<Pool | null>(null);
  const [publisherId, setPublisherId] = useState("");
  const [releases, setReleases] = useState<Release[]>([]);
  const [release, setRelease] = useState("");
  const [serviceId, setServiceId] = useState("");
  const [front, setFront] = useState("");
  const [poolId, setPoolId] = useState("");
  const [membership, setMembership] = useState("open");
  const [ownerInvite, setOwnerInvite] = useState("");
  const attempts = useRef(new Map<string, string>());
  const publisherRequest = useRef(0);

  const refresh = useCallback(async (signal?: AbortSignal) => {
    try {
      const data = await api.aspManagement<Dashboard>("/dashboard", undefined, signal);
      if (signal?.aborted) return;
      setDashboard(data);
      setError("");
      setSelectedPool((pool) => pool ? data.pools.find((item) => item.id === pool.id) ?? null : null);
    } catch (cause) {
      if (!signal?.aborted) setError(cause instanceof Error ? cause.message : "Could not load ASP management.");
    }
  }, []);

  useEffect(() => {
    const controller = new AbortController();
    void refresh(controller.signal);
    const timer = window.setInterval(() => void refresh(controller.signal), 10000);
    return () => { controller.abort(); window.clearInterval(timer); };
  }, [refresh]);

  async function run(action: () => Promise<unknown>, success: string) {
    if (busy) return;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await action();
      setNotice(success);
      await refresh();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "The operation failed.");
    } finally {
      setBusy(false);
    }
  }

  async function request(path: string, body: Record<string, unknown>) {
    const fingerprint = JSON.stringify([path, body]);
    const id = attempts.current.get(fingerprint) ?? operationId();
    attempts.current.set(fingerprint, id);
    const result = await api.aspManagement(path, { ...body, request_id: id });
    attempts.current.delete(fingerprint);
    return result;
  }

  async function invite(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const name = String(new FormData(event.currentTarget).get("name")).trim();
    setInvitation("");
    await run(async () => {
      const result = await api.aspManagement<{ invitation: string; expires_in: number }>("/invitations", { name });
      setInvitation(result.invitation);
    }, "Invitation created. It expires in 10 minutes.");
  }

  async function addPublisher(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = event.currentTarget;
    const fields = new FormData(form);
    await run(async () => {
      await api.aspManagement("/publishers", {
        name: String(fields.get("name")).trim(),
        url: String(fields.get("url")).trim(),
        public_key: String(fields.get("public_key")).trim(),
        token: String(fields.get("token")),
      });
      form.reset();
    }, "Publisher added.");
  }

  async function updatePublisherToken(event: FormEvent<HTMLFormElement>, id: string) {
    event.preventDefault();
    const form = event.currentTarget;
    const token = String(new FormData(form).get("token"));
    await run(async () => { await api.aspManagement(`/publishers/${encodeURIComponent(id)}/token`, { token }); form.reset(); }, "Publisher token updated.");
  }

  async function selectPublisher(id: string) {
    const revision = ++publisherRequest.current;
    setPublisherId(id);
    setRelease("");
    setFront("");
    setReleases([]);
    if (!id) return;
    setError("");
    try {
      const result = await api.aspManagement<Release[]>(`/publishers/${encodeURIComponent(id)}/packages`);
      if (publisherRequest.current === revision) setReleases(result);
    } catch (cause) {
      if (publisherRequest.current === revision) setError(cause instanceof Error ? cause.message : "Could not load Publisher releases.");
    }
  }

  async function prepare(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = event.currentTarget;
    const name = String(new FormData(form).get("name")).trim();
    await run(async () => {
      await request("/services", { name, package: release, publisher_id: publisherId || null, front: null });
      form.reset();
      setRelease("");
    }, "Service prepared.");
  }

  const selected = dashboard?.services.find((service) => service.id === serviceId);
  const supportedPools = dashboard?.pools.filter((pool) => pool.enabled && pool.online && selected && pool.capacity.profiles.includes(selected.package.profile)) ?? [];
  const frontReleases = releases.filter((item) => item.profile === "keel.guest/1");

  return (
    <>
      <section className={managementCard + " space-y-4 p-5"}>
        <div className="flex items-center justify-between gap-3">
          <h2 className="font-semibold">Resource pools</h2>
          <button type="button" className={managementButton.secondary} onClick={() => void refresh()} disabled={busy}>Refresh</button>
        </div>
        {error && <p role="alert" className="text-sm text-red-700">{error}</p>}
        {notice && <p role="status" className="text-sm text-green-700">{notice}</p>}
        <form className="flex flex-wrap items-end gap-3 text-sm" onSubmit={(event) => void invite(event)}>
          <label className="min-w-48 flex-1">Resource pool name<input className={field} name="name" maxLength={128} required /></label>
          <button className={managementButton.primary} disabled={busy}>Create invitation</button>
        </form>
        {invitation && <div className="space-y-2 rounded-lg bg-blue-50 p-3 text-sm">
          <p>Save this one-time invitation for the Agent.</p>
          <code className="block break-all select-all">{invitation}</code>
          <button type="button" className={managementButton.secondary} onClick={() => void navigator.clipboard.writeText(invitation)}>Copy invitation</button>
        </div>}
        <ManagementTable label="Resource pools" columns={["Name", "Backend", "Observed", "Deployment budget", "Status", "Actions"]}>
          {(dashboard?.pools ?? []).map((pool) => (
            <tr key={pool.id} className={managementRow}>
              <td className={managementCell}><div>{pool.name}</div><code className="text-xs">{pool.id}</code></td>
              <td className={managementCell}>{pool.capacity.backend}<div className="text-xs">{pool.capacity.profiles.join(", ")}</div></td>
              <td className={managementCell}>{poolSummary(pool)}</td>
              <td className={managementCell}>{formatAspResources(pool.capacity)}</td>
              <td className={managementCell}>{!pool.online ? "Offline" : pool.enabled ? "Ready" : "Placement paused"}</td>
              <td className={managementCell}><button type="button" className={managementButton.secondary} onClick={() => setSelectedPool(pool)}>Details</button></td>
            </tr>
          ))}
        </ManagementTable>
        {selectedPool && <div className="space-y-2 rounded-lg border border-gray-200 p-4 text-sm">
          <div className="flex items-center justify-between"><h3 className="font-semibold">{selectedPool.name}</h3><button type="button" onClick={() => setSelectedPool(null)}>Close</button></div>
          <p>Architecture: {selectedPool.capacity.architecture} · Storage: {selectedPool.capacity.storage_class ?? "—"}</p>
          <p>ASP deployment budget: {selectedPool.capacity.cpu_millis / 1000} vCPU · {size(selectedPool.capacity.memory_bytes)} · {size(selectedPool.capacity.storage_bytes)} storage</p>
          {selectedPool.capacity.kubernetes && <>
            {Object.entries(selectedPool.capacity.kubernetes.architectures).map(([arch, group]) => <p key={arch}>{arch}: {group.ready.nodes} / {group.nodes} Ready nodes · {group.ready.cpu_millis / 1000} vCPU · {size(group.ready.memory_bytes)} allocatable</p>)}
            <p>{selectedPool.capacity.kubernetes.eligible.nodes} nodes match ASP placement.</p>
          </>}
          <button type="button" className={managementButton.secondary} disabled={busy} onClick={() => void run(
            () => api.aspManagement(`/pools/${selectedPool.id}/enable`, { enabled: !selectedPool.enabled }),
            selectedPool.enabled ? "Placement paused." : "Placement enabled.",
          )}>{selectedPool.enabled ? "Pause placement" : "Enable placement"}</button>
        </div>}
      </section>

      <section className={managementCard + " space-y-4 p-5"}>
        <h2 className="font-semibold">actr publisher</h2>
        <form className="grid gap-3 text-sm sm:grid-cols-2" onSubmit={(event) => void addPublisher(event)}>
          <label>Name<input className={field} name="name" maxLength={128} required /></label>
          <label>HTTPS origin<input className={field} name="url" type="url" required /></label>
          <label>Ed25519 public key (Base64)<input className={field} name="public_key" required /></label>
          <label>Publisher access token (optional)<input className={field} name="token" type="password" autoComplete="new-password" /></label>
          <div><button className={managementButton.primary} disabled={busy}>Add actr publisher</button></div>
        </form>
        <ManagementTable label="actr publishers" columns={["Name", "Origin", "Verification key", "Actions"]}>
          {(dashboard?.publishers ?? []).map((publisher) => <tr key={publisher.id} className={managementRow}>
            <td className={managementCell}>{publisher.name}</td><td className={managementCell}>{publisher.url}</td>
            <td className={managementCell}><code>{publisher.key_id}</code></td>
            <td className={managementCell}><button type="button" className={managementButton.secondary} onClick={() => void selectPublisher(publisher.id)}>Browse packages</button><form className="mt-2 flex gap-2" onSubmit={(event) => void updatePublisherToken(event, publisher.id)}><input className={field} name="token" type="password" autoComplete="new-password" placeholder="New access token" aria-label="New Publisher access token" /><button className={managementButton.secondary} disabled={busy}>Update token</button></form></td>
          </tr>)}
        </ManagementTable>
      </section>

      <section className={managementCard + " space-y-4 p-5"}>
        <h2 className="font-semibold">Prepare Service</h2>
        <form className="grid gap-3 text-sm sm:grid-cols-3" onSubmit={(event) => void prepare(event)}>
          <label>Service name<input className={field} name="name" maxLength={128} required /></label>
          <label>Package source<select className={field} value={publisherId} onChange={(event) => void selectPublisher(event.currentTarget.value)}>
            <option value="">Built-in catalog</option>{(dashboard?.publishers ?? []).map((publisher) => <option key={publisher.id} value={publisher.id}>{publisher.name}</option>)}
          </select></label>
          <label>Service release<select className={field} value={release} onChange={(event) => setRelease(event.currentTarget.value)} required>
            <option value="">Select a Service</option>
            {publisherId ? releases.filter((item) => ["actr.component/1", "actr.container/1", "actr.native/1"].includes(item.profile)).map((item) => <option key={item.sha256} value={item.sha256}>{item.type} · {item.sha256.slice(0, 12)}</option>) : Object.values(dashboard?.packages ?? {}).map((item) => <option key={item.name} value={item.name}>{item.name} · {item.profile}</option>)}
          </select></label>
          <div><button className={managementButton.primary} disabled={busy || !release}>Prepare Service</button></div>
        </form>
      </section>

      <section className={managementCard + " space-y-4 p-5"}>
        <h2 className="font-semibold">Service operations</h2>
        <label className="block text-sm">Service<select className={field} value={serviceId} onChange={(event) => { setServiceId(event.currentTarget.value); setOwnerInvite(""); setPoolId(""); }}>
          <option value="">Select a Service</option>{(dashboard?.services ?? []).filter((service) => service.state !== "deleted").map((service) => <option key={service.id} value={service.id}>{service.name} · {service.state}</option>)}
        </select></label>
        {selected && <div className="space-y-3 text-sm">
          <p><code>{selected.package.service.actor_type}</code> · {selected.package.profile}</p>
          <p>Status: {selected.state} · Pool: {dashboard?.pools.find((pool) => pool.id === selected.pool_id)?.name ?? "—"}</p>
          {selected.realm && <p>Application: {selected.realm} · Actr ID: {selected.actr_id ?? "pending"}</p>}
          {selected.state === "available" && !selected.package.front && selected.package.publisher_id && <>
            <button type="button" className={managementButton.secondary} onClick={() => void selectPublisher(selected.package.publisher_id!)}>Load matching Front releases</button>
            {publisherId === selected.package.publisher_id && frontReleases.length > 0 && <div className="flex gap-2"><select className={field} value={front} onChange={(event) => setFront(event.currentTarget.value)}><option value="">Select a Front</option>{frontReleases.map((item) => <option key={item.sha256} value={item.sha256}>{item.type}</option>)}</select><button type="button" className={managementButton.secondary} disabled={busy || !front} onClick={() => void run(() => api.aspManagement(`/services/${selected.id}/front`, { sha256: front }), "Front attached.")}>Attach Front</button></div>}
          </>}
          {selected.state === "available" && selected.package.front && <div className="flex gap-2"><select className={field} value={poolId} onChange={(event) => setPoolId(event.currentTarget.value)}><option value="">Select a resource pool</option>{supportedPools.map((pool) => <option key={pool.id} value={pool.id}>{pool.name}</option>)}</select><button type="button" className={managementButton.secondary} disabled={busy || !poolId} onClick={() => void run(() => api.aspManagement(`/services/${selected.id}/reserve`, { pool_id: poolId }), "Service reserved.")}>Reserve</button></div>}
          {selected.state === "reserved" && selected.lease_id && <>
            <p>Reserved until {new Date((selected.lease_until ?? 0) * 1000).toLocaleString()}</p>
            <div className="flex flex-wrap gap-2">
              {[true, false].map((renew) => <button type="button" key={String(renew)} className={managementButton.secondary} disabled={busy} onClick={() => void run(() => api.aspManagement(`/services/${selected.id}/lease`, { lease_id: selected.lease_id, renew }), renew ? "Reservation renewed." : "Reservation released.")}>{renew ? "Renew reservation" : "Release reservation"}</button>)}
              <select className={field} value={membership} onChange={(event) => setMembership(event.currentTarget.value)}><option value="open">Open</option><option value="invite-only">Invitation required</option></select>
              <button type="button" className={managementButton.primary} disabled={busy} onClick={() => void run(() => request(`/services/${selected.id}/initialize`, { lease_id: selected.lease_id, open: membership === "open" }), "Initialization requested.")}>Initialize</button>
            </div>
          </>}
          <div className="flex flex-wrap gap-2">
            {(["start", "stop", "restart", "delete"] as const).filter((action) => ({
              start: ["stopped", "failed"], stop: ["running"], restart: ["running"], delete: ["running", "stopped", "failed"],
            })[action].includes(selected.state) && (action !== "delete" || selected.deployment || (selected.state === "failed" && !selected.application))).map((action) => <button type="button" key={action} className={managementButton.secondary} disabled={busy} onClick={() => {
              if (action === "delete" && !window.confirm("Delete this Service and its dedicated data?")) return;
              void run(() => request(`/services/${selected.id}/actions`, { action }), `${action} requested.`);
            }}>{action[0].toUpperCase() + action.slice(1)}</button>)}
            {selected.state === "running" && selected.deployment?.open_join === false && <button type="button" className={managementButton.secondary} disabled={busy} onClick={() => void run(async () => {
              const result = await api.aspManagement<{ invite: string }>(`/services/${selected.id}/owner-invite`);
              setOwnerInvite(result.invite);
            }, "Owner invitation available.")}>Show owner invitation</button>}
          </div>
          {ownerInvite && <code className="block break-all select-all">{ownerInvite}</code>}
        </div>}
      </section>

      <section className={managementCard + " overflow-hidden"}>
        <h2 className="px-4 py-3 font-semibold">Operations</h2>
        <ManagementTable label="ASP operations" columns={["Operation", "Service", "Status", "Details"]}>
          {(dashboard?.operations ?? []).map((item) => <tr key={item.id} className={managementRow}><td className={managementCell}>{item.action}</td><td className={managementCell}>{dashboard?.services.find((service) => service.id === item.service_id)?.name ?? item.service_id}</td><td className={managementCell}>{item.phase}</td><td className={managementCell}>{item.detail}</td></tr>)}
        </ManagementTable>
      </section>
    </>
  );
}
