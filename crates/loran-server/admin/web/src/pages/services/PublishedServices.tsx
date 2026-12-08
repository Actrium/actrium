import { useEffect, useRef, useState, type FormEvent } from "react";
import { Link } from "react-router-dom";
import { Plus, RefreshCw } from "lucide-react";
import { api, type AspInventory, type PublishedPackage } from "../../lib/api";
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

const field =
  "mt-1 w-full rounded-lg border border-gray-300 bg-white px-3 py-2 text-sm";
const serviceProfiles = [
  "actr.component/1",
  "actr.container/1",
  "actr.native/1",
];
const pageSize = 10;

type PreparedService = AspInventory["prepared_services"][number];

export function PublishedServices({
  inventory,
  dashboard,
  onRefresh,
}: {
  inventory: AspInventory | null;
  dashboard: Dashboard | null;
  onRefresh: () => Promise<void>;
}) {
  const [dialog, setDialog] = useState(false);
  const [source, setSource] = useState("local");
  const [localReleases, setLocalReleases] = useState<PublishedPackage[]>([]);
  const [externalReleases, setExternalReleases] = useState<PublisherRelease[]>(
    [],
  );
  const [release, setRelease] = useState("");
  const [loadingReleases, setLoadingReleases] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [releaseRefresh, setReleaseRefresh] = useState(0);
  const attempt = useRef<{ fingerprint: string; id: string } | null>(null);

  useEffect(() => {
    if (!dialog || source === "builtin") return;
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

  async function prepare(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy || !release) return;
    const form = event.currentTarget;
    const name = String(new FormData(form).get("name")).trim();
    if (!name) return;
    const fingerprint = JSON.stringify([source, name, release]);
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
        });
      } else {
        await api.aspManagement("/services", {
          name,
          package: release,
          publisher_id: source === "builtin" ? null : source,
          front: null,
          request_id: requestId,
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
  const selected = all.find((service) => service.id === selectedId);
  const sourceName = (service: PreparedService) => {
    const publisherId = dashboard?.services.find(
      (item) => item.id === service.id,
    )?.package.publisher_id;
    return publisherId
      ? (dashboard?.publishers.find((item) => item.id === publisherId)?.name ??
          "External Publisher")
      : "Local Publisher or built-in";
  };

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <h2 className="font-semibold text-gray-900">Prepared Services</h2>
          <p className="mt-1 text-sm text-gray-500">
            Verified packages ready to select when creating an Application.
          </p>
        </div>
        <button
          type="button"
          className={managementButton.primary}
          onClick={() => {
            setError("");
            setSource("local");
            setRelease("");
            setDialog(true);
          }}
        >
          <Plus size={16} /> Prepare Service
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
        <p className="text-sm text-gray-500">Loading prepared Services…</p>
      ) : (
        <>
          <label className="block max-w-sm text-sm text-gray-600">
            Search prepared Services
            <input
              className={field}
              type="search"
              value={query}
              onChange={(event) => {
                setQuery(event.target.value);
                setPage(0);
              }}
              placeholder="Name, type or profile"
            />
          </label>
          <section className={managementCard + " overflow-hidden"}>
            <ManagementTable
              label="Prepared Services"
              columns={[
                "Service",
                "Workload profile",
                "Resource requirements",
                "",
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
                      <code className="text-xs text-gray-500">
                        {service.service_type}
                      </code>
                    </td>
                    <td className={managementCell}>{service.profile}</td>
                    <td className={managementCell}>
                      {formatAspResources(service.resources)}
                    </td>
                    <td className={managementCell}>
                      <button
                        type="button"
                        className={managementButton.secondary}
                        onClick={() => setSelectedId(service.id)}
                      >
                        Details
                      </button>
                    </td>
                  </tr>
                ))}
              {filtered.length === 0 && (
                <tr>
                  <td colSpan={4} className={managementCell + " text-gray-500"}>
                    {query
                      ? "No Services match your search."
                      : "No prepared Services yet. Prepare a signed package to get started."}
                  </td>
                </tr>
              )}
            </ManagementTable>
            {pageCount > 1 && (
              <div className="flex items-center justify-between border-t border-gray-100 px-4 py-3 text-sm text-gray-500">
                <span>
                  Page {safePage + 1} of {pageCount}
                </span>
                <div className="flex gap-2">
                  <button
                    type="button"
                    className={managementButton.secondary}
                    disabled={safePage === 0}
                    onClick={() => setPage(safePage - 1)}
                  >
                    Previous
                  </button>
                  <button
                    type="button"
                    className={managementButton.secondary}
                    disabled={safePage + 1 >= pageCount}
                    onClick={() => setPage(safePage + 1)}
                  >
                    Next
                  </button>
                </div>
              </div>
            )}
          </section>
        </>
      )}
      {dialog && (
        <ManagementDialog
          title="Prepare Service"
          busy={busy}
          onClose={() => setDialog(false)}
        >
          <p className="mb-4 text-sm text-gray-600">
            Choose a signed Service package. Its Realm and resource pool are
            selected when an Application is created.
          </p>
          <form
            className="space-y-4 text-sm"
            onSubmit={(event) => void prepare(event)}
          >
            <label className="block">
              Service name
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
                <option value="local">Local actr publisher</option>
                <option value="builtin">Built-in catalog</option>
                {(dashboard?.publishers ?? []).map((publisher) => (
                  <option key={publisher.id} value={publisher.id}>
                    {publisher.name}
                  </option>
                ))}
              </select>
            </label>
            <label className="block">
              Service release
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
                    : "Select a published Service"}
                </option>
                {source === "local" &&
                  localReleases
                    .filter((item) => serviceProfiles.includes(item.runtime))
                    .map((item) => (
                      <option key={item.sha256} value={item.sha256}>
                        {item.actr_type} · {item.sha256.slice(0, 12)}
                      </option>
                    ))}
                {source === "builtin" &&
                  Object.values(dashboard?.packages ?? {}).map((item) => (
                    <option key={item.name} value={item.name}>
                      {item.name} · {item.profile}
                    </option>
                  ))}
                {source !== "local" &&
                  source !== "builtin" &&
                  externalReleases
                    .filter((item) => serviceProfiles.includes(item.profile))
                    .map((item) => (
                      <option key={item.sha256} value={item.sha256}>
                        {item.type} · {item.sha256.slice(0, 12)}
                      </option>
                    ))}
              </select>
            </label>
            {source !== "builtin" && (
              <button
                type="button"
                className={managementButton.secondary}
                disabled={busy || loadingReleases}
                onClick={() => setReleaseRefresh((value) => value + 1)}
              >
                <RefreshCw size={14} /> Refresh releases
              </button>
            )}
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
                disabled={busy || loadingReleases || !release}
              >
                {busy ? "Verifying package…" : "Prepare Service"}
              </button>
            </div>
          </form>
        </ManagementDialog>
      )}
      {selected && (
        <ManagementDialog
          title={selected.name}
          busy={false}
          onClose={() => setSelectedId(null)}
        >
          <dl className="space-y-3 text-sm">
            <div>
              <dt className="font-medium text-gray-500">Service type</dt>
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
            Select this Service when creating an Application from a template.
          </p>
          <Link to="/admin/apps" className={managementButton.primary + " mt-3"}>
            Open Applications
          </Link>
        </ManagementDialog>
      )}
    </div>
  );
}
