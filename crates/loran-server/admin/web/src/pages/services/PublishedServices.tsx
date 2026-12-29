import { useEffect, useRef, useState, type FormEvent } from "react";
import { Link } from "react-router-dom";
import { Plus, RefreshCw } from "lucide-react";
import { api, type AspInventory, type AspResources, type PublishedPackage } from "../../lib/api";
import { readWorkloadConfig, verifyPackageProfile, type PackageProfileField } from "../../lib/package-profile";
import { formatAspResources } from "../../lib/asp-resources";
import { operationId } from "../../lib/utils";
import { ManagementDialog } from "../../components/ui/ManagementDialog";
import {
  managementButton,
  managementCard,
  managementCell,
  managementRow,
  ManagementTable,
} from "../../components/ui/ManagementControls";
import type { Dashboard, PublisherRelease } from "./asp-management-types";
import { PageNav } from "./asp-ui-common";

const field =
  "mt-1 w-full rounded-lg border border-gray-300 bg-white px-3 py-2 text-sm";
const serviceProfiles = [
  "actr.component/1",
  "actr.container/1",
  "actr.native/1",
];
const pageSize = 10;

type PreparedService = AspInventory["prepared_services"][number];
type Budget = { cpu: string; memory: string; storage: string };

function asResources(budget: Budget): AspResources | null {
  const values = [Number(budget.cpu) * 1000, Number(budget.memory) * 1024 ** 3, Number(budget.storage) * 1024 ** 3].map(Math.round);
  if (values.some((value) => !Number.isSafeInteger(value) || value <= 0)) return null;
  return { cpu_millis: values[0], memory_bytes: values[1], storage_bytes: values[2] };
}

function budgetFor(resources: AspResources): Budget {
  return { cpu: String(resources.cpu_millis / 1000), memory: String(resources.memory_bytes / 1024 ** 3), storage: String(resources.storage_bytes / 1024 ** 3) };
}

function BudgetFields({ value, onChange, disabled }: { value: Budget; onChange: (value: Budget) => void; disabled: boolean }) {
  return <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
    {([ ["cpu", "CPU (vCPU)"], ["memory", "Memory (GiB)"], ["storage", "Storage (GiB)"] ] as const).map(([key, label]) => (
      <label key={key} className="block">{label}
        <input className={field} type="number" min="0.001" step="0.001" required disabled={disabled} value={value[key]} onChange={(event) => onChange({ ...value, [key]: event.currentTarget.value })} />
      </label>
    ))}
  </div>;
}

export function PublishedServices({
  inventory,
  dashboard,
  writesEnabled,
  onRefresh,
}: {
  inventory: AspInventory | null;
  dashboard: Dashboard | null;
  writesEnabled: boolean;
  onRefresh: () => Promise<void>;
}) {
  const [dialog, setDialog] = useState(false);
  const [source, setSource] = useState("local");
  const [localReleases, setLocalReleases] = useState<PublishedPackage[]>([]);
  const [externalReleases, setExternalReleases] = useState<PublisherRelease[]>(
    [],
  );
  const [release, setRelease] = useState("");
  const [poolId, setPoolId] = useState("");
  const [budget, setBudget] = useState<Budget>({ cpu: "2", memory: "4", storage: "1" });
  const [editPoolId, setEditPoolId] = useState("");
  const [editBudget, setEditBudget] = useState<Budget>({ cpu: "2", memory: "4", storage: "1" });
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [loadingReleases, setLoadingReleases] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [releaseRefresh, setReleaseRefresh] = useState(0);
  const [formProfile, setFormProfile] = useState<{ selection: string; fields: PackageProfileField[] } | null>(null);
  const [profileError, setProfileError] = useState("");
  const [profileRetry, setProfileRetry] = useState(0);
  const releases = (source === "local"
    ? localReleases.map(({ actr_type, runtime, ...item }) => ({ ...item, type: actr_type, profile: runtime }))
    : externalReleases
  ).filter((item) => serviceProfiles.includes(item.profile));
  const canPreview = (item: typeof releases[number]) =>
    !!item.signing_key_id && item.profile_href === `/actr/publisher/v1/packages/${item.sha256}/profile`;
  const selectedRelease = releases.find((item) => item.sha256 === release && canPreview(item));
  const selectedProfile = selectedRelease?.profile;
  const selectedType = selectedRelease?.type;
  const selectedKey = selectedRelease?.signing_key_id;
  const selection = JSON.stringify([source, release, selectedType, selectedProfile, selectedKey]);
  const fields = selectedRelease && formProfile?.selection === selection ? formProfile.fields : null;
  const attempt = useRef<{ fingerprint: string; id: string } | null>(null);
  const availablePools = (inventory?.pools ?? []).filter((pool) => pool.online && pool.enabled && !pool.assigned_service_id && (pool.backend !== "kubernetes" || pool.storage_class) && !!selectedProfile && pool.profiles.includes(selectedProfile));
  const selectedPool = availablePools.find((pool) => pool.id === poolId);

  useEffect(() => {
    setPoolId("");
    setBudget({ cpu: "2", memory: "4", storage: selectedProfile === "actr.container/1" ? "2" : "1" });
  }, [selectedProfile, release]);

  useEffect(() => {
    if (!dialog) return;
    const controller = new AbortController();
    setLoadingReleases(true);
    setError("");
    const loading =
      source === "local"
        ? api.listAspReleases(controller.signal).then((items) => {
            if (!controller.signal.aborted) setLocalReleases(items);
          })
        : api
            .aspManagement<
              PublisherRelease[]
            >(`/publishers/${encodeURIComponent(source)}/packages`, undefined, controller.signal)
            .then((items) => {
              if (!controller.signal.aborted) setExternalReleases(items);
            });
    void loading
      .catch((cause: unknown) => {
        if (!controller.signal.aborted)
          setError(
            cause instanceof Error ? cause.message : "Could not load releases.",
          );
      })
      .finally(() => {
        if (!controller.signal.aborted) setLoadingReleases(false);
      });
    return () => controller.abort();
  }, [dialog, source, releaseRefresh]);

  useEffect(() => {
    if (!dialog || !release) return;
    const controller = new AbortController();
    setFormProfile(null);
    setProfileError("");
    attempt.current = null;

    async function load() {
      if (!selectedType || !selectedProfile || !selectedKey) {
        throw new Error("Select a release with a signed Package Profile.");
      }
      const document = await api.aspPackageProfile(release, source, controller.signal);
      const publisher = selectedType.split("/")[0];
      if (selectedKey !== document.signature.key_id) throw new Error("Release and Package Profile signing keys differ.");
      const key = await api.publisherKey(publisher, selectedKey, controller.signal);
      const fields = await verifyPackageProfile(document, release, selectedType, selectedProfile, key);
      if (!controller.signal.aborted) setFormProfile({ selection, fields });
    }

    function failed(error: unknown) {
      if (!controller.signal.aborted) setProfileError(
        error instanceof Error ? error.message : "Could not load the Package Profile.",
      );
    }
    void load().catch(failed);
    return () => {
      controller.abort();
    };
  }, [dialog, release, source, selection, profileRetry, selectedType, selectedProfile, selectedKey]);

  async function prepare(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy || !release || !poolId || fields === null) return;
    const form = event.currentTarget;
    const name = String(new FormData(form).get("name")).trim();
    if (!name) return;
    const resources = asResources(budget);
    if (!resources) { setError("Enter positive CPU, memory and storage budgets."); return; }
    let workloadConfig;
    try {
      workloadConfig = readWorkloadConfig(fields, new FormData(form));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Invalid workload parameters.");
      return;
    }
    const fingerprint = JSON.stringify([source, name, release, poolId, resources]);
    const requestId =
      attempt.current?.fingerprint === fingerprint
        ? attempt.current.id
        : operationId();
    attempt.current = { fingerprint, id: requestId };
    setBusy(true);
    setError("");
    setNotice("");
    try {
      if (source === "local") {
        await api.prepareAspService({
          name,
          service_digest: release,
          request_id: requestId,
          pool_id: poolId,
          resources,
          workload_config: workloadConfig,
        });
      } else {
        await api.aspManagement("/services", {
          name,
          package: release,
          publisher_id: source,
          front: null,
          request_id: requestId,
          pool_id: poolId,
          resources,
          workload_config: workloadConfig,
        });
      }
      attempt.current = null;
      setDialog(false);
      setRelease("");
      setNotice(`${name} is ready to select when creating an Application.`);
      await onRefresh();
    } catch (cause) {
      setError(
        cause instanceof Error ? cause.message : "Service preparation failed.",
      );
    } finally {
      setBusy(false);
    }
  }

  const all = inventory?.prepared_services ?? [];
  const filtered = all.filter((service) =>
    `${service.name} ${service.service_type} ${service.profile}`
      .toLowerCase()
      .includes(query.toLowerCase().trim()),
  );
  const pageCount = Math.max(1, Math.ceil(filtered.length / pageSize));
  const safePage = Math.min(page, pageCount - 1);
  useEffect(() => {
    if (page !== safePage) setPage(safePage);
  }, [page, safePage]);
  const selected = all.find((service) => service.id === selectedId);
  const poolName = (id: string | null) => inventory?.pools.find((pool) => pool.id === id)?.name ?? "Needs resource pool";
  function showDetails(service: PreparedService) {
    setError("");
    setConfirmDelete(false);
    setEditPoolId(service.pool_id ?? "");
    setEditBudget(budgetFor(service.resources));
    setSelectedId(service.id);
  }
  async function savePlacement(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!selected || !editPoolId || busy) return;
    const resources = asResources(editBudget);
    if (!resources) { setError("Enter positive CPU, memory and storage budgets."); return; }
    setBusy(true);
    setError("");
    try {
      await api.aspManagement(`/services/${encodeURIComponent(selected.id)}/placement`, { pool_id: editPoolId, resources });
      setSelectedId(null);
      setNotice(`${selected.name} placement updated.`);
      await onRefresh();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not update actr placement.");
    } finally { setBusy(false); }
  }
  async function removePrepared() {
    if (!selected || busy) return;
    setBusy(true);
    setError("");
    try {
      await api.deleteAspPreparedService(selected.id);
      setSelectedId(null);
      setNotice(`${selected.name} was removed and its budget released.`);
      await onRefresh();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not remove prepared actr.");
    } finally { setBusy(false); }
  }
  const sourceName = (service: PreparedService) => {
    const publisherId = dashboard?.services.find(
      (item) => item.id === service.id,
    )?.package.publisher_id;
    return publisherId
      ? (dashboard?.publishers.find((item) => item.id === publisherId)?.name ??
          "External Publisher")
      : (dashboard?.local_publisher?.name ?? "Local actr publisher");
  };

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <h2 className="font-semibold text-gray-900">Prepared actrs</h2>
          <p className="mt-1 text-sm text-gray-500">
            Verified packages ready to select when creating an Application.
          </p>
        </div>
        <button
          type="button"
          className={managementButton.primary}
          disabled={!writesEnabled}
          onClick={() => {
            setError("");
            setSource("local");
            setRelease("");
            setDialog(true);
          }}
        >
          <Plus size={16} /> Prepare actr
        </button>
      </div>
      {notice && (
        <p
          role="status"
          className="rounded-lg bg-green-50 px-4 py-3 text-sm text-green-800"
        >
          {notice}
        </p>
      )}
      {inventory === null ? (
        <p className="text-sm text-gray-500">Loading prepared actrs…</p>
      ) : (
        <>
          <label className="block max-w-sm text-sm text-gray-600">
            Search prepared actrs
            <input
              className={field}
              type="search"
              value={query}
              onChange={(event) => {
                setQuery(event.target.value);
                setPage(0);
              }}
              placeholder="Search actr name or package"
            />
          </label>
          <section className={managementCard + " overflow-hidden"}>
            <ManagementTable
              label="Prepared actrs"
              columns={[
                "actr name",
                "actr package",
                "Workload profile",
                "Resource pool",
                "Resource budget",
                "Actions",
              ]}
            >
              {filtered
                .slice(safePage * pageSize, (safePage + 1) * pageSize)
                .map((service) => (
                  <tr key={service.id} className={managementRow}>
                    <td className={managementCell}>
                      <div className="font-medium text-gray-900">
                        {service.name}
                      </div>
                    </td>
                    <td className={managementCell}><code className="text-xs text-gray-500">{service.service_type}</code></td>
                    <td className={managementCell}>{service.profile}</td>
                    <td className={managementCell}>{poolName(service.pool_id)}</td>
                    <td className={managementCell}>
                      {formatAspResources(service.resources)}
                    </td>
                    <td className={managementCell}>
                      <button
                        type="button"
                        className={managementButton.secondary}
                        onClick={() => showDetails(service)}
                      >
                        Details
                      </button>
                    </td>
                  </tr>
                ))}
              {filtered.length === 0 && (
                <tr>
                  <td colSpan={6} className={managementCell + " text-gray-500"}>
                    {query
                      ? "No actrs match your search."
                      : "No prepared actrs yet. Prepare a signed actr package to get started."}
                  </td>
                </tr>
              )}
            </ManagementTable>
            <PageNav page={safePage} count={pageCount} onChange={setPage} />
          </section>
        </>
      )}
      {dialog && (
        <ManagementDialog
          title="Prepare actr"
          busy={busy}
          onClose={() => setDialog(false)}
        >
          <p className="mb-4 text-sm text-gray-600">
            Choose a signed actr package and resource pool. Its budget is
            reserved until the actr is removed and cleaned up.
          </p>
          <form
            className="space-y-4 text-sm"
            onSubmit={(event) => void prepare(event)}
          >
            <label className="block">
              actr name
              <input
                className={field}
                name="name"
                maxLength={128}
                required
                disabled={busy}
              />
            </label>
            <label className="block">
              Package source
              <select
                className={field}
                value={source}
                disabled={busy}
                onChange={(event) => {
                  setSource(event.target.value);
                  setRelease("");
                  setLocalReleases([]);
                  setExternalReleases([]);
                  setError("");
                }}
              >
                <option value="local">
                  {dashboard?.local_publisher?.name ?? "Local actr publisher"}
                </option>
                {(dashboard?.publishers ?? []).map((publisher) => (
                  <option key={publisher.id} value={publisher.id}>
                    {publisher.name}
                  </option>
                ))}
              </select>
            </label>
            <label className="block">
              Published actr package
              <select
                className={field}
                value={release}
                required
                disabled={busy || loadingReleases}
                onChange={(event) => setRelease(event.target.value)}
              >
                <option value="">
                  {loadingReleases
                    ? "Loading releases…"
                    : "Select a published actr package"}
                </option>
                {releases.map((item) => (
                  <option key={item.sha256} value={item.sha256} disabled={!canPreview(item)}>
                    {item.type} · {item.sha256.slice(0, 12)}{canPreview(item) ? "" : " · Download only"}
                  </option>
                ))}
              </select>
            </label>
            {releases.some((item) => !canPreview(item)) && (
              <p className="text-sm text-amber-800">
                Download-only releases need a Package Profile signed with the Publisher release key.
                Ask the Publisher to republish them, even if they have no configuration fields.
              </p>
            )}
            <button
              type="button"
              className={managementButton.secondary}
              disabled={busy || loadingReleases}
              onClick={() => { setRelease(""); setReleaseRefresh((value) => value + 1); }}
            >
              <RefreshCw size={14} /> Refresh releases
            </button>
            <label className="block">
              Resource pool
              <select className={field} value={poolId} required disabled={busy || !selectedProfile} onChange={(event) => setPoolId(event.currentTarget.value)}>
                <option value="">{selectedProfile ? "Select an online resource pool" : "Select a release first"}</option>
                {availablePools.map((pool) => <option key={pool.id} value={pool.id}>{pool.name}</option>)}
              </select>
            </label>
            {selectedProfile && availablePools.length === 0 && <p className="text-amber-800">No online, enabled resource pool supports this workload profile.</p>}
            {selectedPool && <p className="text-gray-500">Available ASP budget · {formatAspResources(selectedPool.available)}</p>}
            {release && fields === null && (
              <div aria-live="polite">
                {profileError ? (
                  <p>{profileError} <button type="button" className={managementButton.secondary} onClick={() => setProfileRetry((value) => value + 1)}>Retry Profile</button></p>
                ) : <p>Preparing workload parameter form…</p>}
              </div>
            )}
            {fields !== null && fields.length > 0 && (
              <fieldset key={selection} className="space-y-3" disabled={busy} onChange={() => { attempt.current = null; }}>
                <legend className="font-medium">Workload parameters</legend>
                {fields.map((parameter) => (
                  <label className="block" key={parameter.name}>
                    {parameter.name}
                    {parameter.description && <span className="block text-gray-600">{parameter.description}</span>}
                    {parameter.type === "boolean" ? (
                      <select className={field} name={`workload:${parameter.name}`} required={parameter.required} defaultValue="">
                        <option value="">Select a value</option>
                        <option value="true">True</option>
                        <option value="false">False</option>
                      </select>
                    ) : (
                      <input className={field} name={`workload:${parameter.name}`} required={parameter.required}
                        type={parameter.input} step={parameter.type === "integer" ? 1 : undefined}
                        placeholder={parameter.constraints?.allowed_schemes.map((scheme) => `${scheme}://`).join(" or ")}
                        autoComplete={parameter.input === "password" ? "new-password" : undefined} />
                    )}
                  </label>
                ))}
              </fieldset>
            )}
            <BudgetFields value={budget} onChange={setBudget} disabled={busy} />
            <p className="text-xs text-gray-500">This is an ASP budget, not a reservation of physical cluster or VM resources.</p>
            {error && (
              <p role="alert" className="text-red-700">
                {error}
              </p>
            )}
            <div className="flex justify-end gap-2">
              <button
                type="button"
                className={managementButton.secondary}
                disabled={busy}
                onClick={() => setDialog(false)}
              >
                Cancel
              </button>
              <button
                className={managementButton.primary}
                disabled={busy || loadingReleases || fields === null || !release || !poolId || !asResources(budget)}
              >
                {busy ? "Verifying package…" : "Prepare actr"}
              </button>
            </div>
          </form>
        </ManagementDialog>
      )}
      {selected && (
        <ManagementDialog
          title={selected.name}
          busy={busy}
          onClose={() => { setSelectedId(null); setError(""); }}
        >
          <dl className="space-y-3 text-sm">
            <div>
              <dt className="font-medium text-gray-500">actr type</dt>
              <dd className="break-all">{selected.service_type}</dd>
            </div>
            <div>
              <dt className="font-medium text-gray-500">Source</dt>
              <dd>{sourceName(selected)}</dd>
            </div>
            <div>
              <dt className="font-medium text-gray-500">Workload profile</dt>
              <dd>{selected.profile}</dd>
            </div>
            <div>
              <dt className="font-medium text-gray-500">Resource pool</dt>
              <dd>{poolName(selected.pool_id)}</dd>
            </div>
            <div>
              <dt className="font-medium text-gray-500">
                Resource requirements
              </dt>
              <dd>{formatAspResources(selected.resources)}</dd>
            </div>
            <div>
              <dt className="font-medium text-gray-500">Package SHA-256</dt>
              <dd className="break-all font-mono text-xs">
                {selected.service_digest}
              </dd>
            </div>
          </dl>
          <p className="mt-5 text-sm text-gray-600">
            Select this actr when creating an Application from a template.
          </p>
          {error && <p role="alert" className="mt-3 text-sm text-red-700">{error}</p>}
          {writesEnabled && <form className="mt-5 space-y-3 text-sm" onSubmit={(event) => void savePlacement(event)}>
            <label className="block">Change resource pool
              <select className={field} value={editPoolId} required disabled={busy} onChange={(event) => setEditPoolId(event.currentTarget.value)}>
                <option value="">Select an online resource pool</option>
                {(inventory?.pools ?? []).filter((pool) => pool.online && pool.enabled && (!pool.assigned_service_id || pool.assigned_service_id === selected.id) && (pool.backend !== "kubernetes" || pool.storage_class) && pool.profiles.includes(selected.profile)).map((pool) => <option key={pool.id} value={pool.id}>{pool.name} · available {formatAspResources(pool.available)}</option>)}
              </select>
            </label>
            <BudgetFields value={editBudget} onChange={setEditBudget} disabled={busy} />
            <button className={managementButton.secondary} disabled={busy || !editPoolId || !asResources(editBudget)}>Save placement</button>
          </form>}
          {writesEnabled && <div className="mt-4 text-sm">
            {confirmDelete ? <div className="space-y-2"><p>Remove this prepared actr and release its ASP budget?</p><button type="button" className={managementButton.secondary} disabled={busy} onClick={() => void removePrepared()}>Confirm removal</button></div> :
              <button type="button" className={managementButton.secondary} disabled={busy} onClick={() => setConfirmDelete(true)}>Remove prepared actr</button>}
          </div>}
          <Link to="/admin/apps" className={managementButton.primary + " mt-3"}>
            Open Applications
          </Link>
        </ManagementDialog>
      )}
    </div>
  );
}
