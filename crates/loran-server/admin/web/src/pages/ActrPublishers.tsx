import { useEffect, useRef, useState, type FormEvent } from "react";
import { Plus, RefreshCw } from "lucide-react";
import { ApplicationPublisherLayout } from "../components/layout/ApplicationPublisherLayout";
import { ConfirmModal } from "../components/ui/ConfirmModal";
import { ManagementDialog } from "../components/ui/ManagementDialog";
import {
  ManagementStatus,
  ManagementTable,
  managementButton,
  managementCard,
  managementCell,
  managementRow,
} from "../components/ui/ManagementControls";
import { TablePagination, usePagination } from "../components/ui/TablePagination";
import { api, type ActrPublisherSource, type PublishedPackage } from "../lib/api";

const field = "w-full rounded-lg border border-gray-300 bg-white px-3 py-2 text-sm";

function PublisherEditorDialog({
  existing,
  onClose,
  onSaved,
}: {
  existing: ActrPublisherSource | null;
  onClose: () => void;
  onSaved: (publisher: ActrPublisherSource) => void;
}) {
  const [name, setName] = useState(existing?.name ?? "");
  const [url, setUrl] = useState(existing?.url ?? "");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");

  async function handleSubmit(event: FormEvent) {
    event.preventDefault();
    setSaving(true);
    setError("");
    try {
      const saved = existing
        ? await api.updateActrPublisher(existing.id, {
            name: name.trim(),
            url: url.trim(),
          })
        : await api.createActrPublisher({
            name: name.trim(),
            url: url.trim(),
          });
      onSaved(saved);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not save Actr Publisher.");
    } finally {
      setSaving(false);
    }
  }

  return (
    <ManagementDialog
      title={existing ? "Edit Actr Publisher" : "Add Actr Publisher"}
      busy={saving}
      onClose={onClose}
    >
      <form onSubmit={(event) => void handleSubmit(event)} className="space-y-4 text-sm">
        <label className="grid gap-1 font-medium text-gray-700">
          Name
          <input
            className={field}
            value={name}
            maxLength={128}
            required
            disabled={saving}
            placeholder="e.g. Askaway Publisher"
            onChange={(event) => setName(event.target.value)}
          />
        </label>
        <label className="grid gap-1 font-medium text-gray-700">
          Actr Publisher URL
          <input
            className={field + " font-mono"}
            type="url"
            value={url}
            required
            disabled={saving}
            placeholder="https://publisher.example"
            onChange={(event) => setUrl(event.target.value)}
          />
          <span className="text-xs font-normal text-gray-500">
            HTTPS origin exposing /actr/publisher/v1/packages.
          </span>
        </label>
        {error && (
          <p role="alert" className="text-sm text-red-700">
            {error}
          </p>
        )}
        <div className="flex justify-end gap-2 pt-2">
          <button
            type="button"
            className={managementButton.secondary}
            disabled={saving}
            onClick={onClose}
          >
            Cancel
          </button>
          <button type="submit" className={managementButton.primary} disabled={saving}>
            {saving ? "Verifying..." : existing ? "Save changes" : "Verify & Add Publisher"}
          </button>
        </div>
      </form>
    </ManagementDialog>
  );
}

function PublisherPackagesDialog({
  publisher,
  packages,
  loading,
  error,
  onRefresh,
  onClose,
}: {
  publisher: ActrPublisherSource;
  packages: PublishedPackage[] | null;
  loading: boolean;
  error: string;
  onRefresh: () => void;
  onClose: () => void;
}) {
  return (
    <ManagementDialog title={`Packages · ${publisher.name}`} busy={loading} onClose={onClose}>
      <div className="space-y-3 text-sm">
        <div className="flex items-center justify-between gap-2">
          <code className="break-all text-xs text-gray-600">{publisher.url}</code>
          <button
            type="button"
            className={managementButton.secondary}
            disabled={loading}
            onClick={onRefresh}
          >
            <RefreshCw className={"h-3.5 w-3.5" + (loading ? " animate-spin" : "")} />
            Refresh
          </button>
        </div>
        {error && (
          <p role="alert" className="text-sm text-red-700">
            {error}
          </p>
        )}
        {loading && !packages && <p className="text-gray-500">Loading published packages…</p>}
        {packages && (
          <div className="max-h-96 space-y-2 overflow-y-auto rounded-lg border border-gray-200 bg-gray-50 p-3">
            <p className="text-xs font-medium text-gray-600">
              {packages.length} published package{packages.length === 1 ? "" : "s"}
            </p>
            {packages.length === 0 ? (
              <p className="text-sm text-gray-500">No published packages returned by this source.</p>
            ) : (
              <ul className="space-y-2">
                {packages.map((pkg) => (
                  <li
                    key={`${pkg.sha256}-${pkg.actr_type}`}
                    className="rounded-lg border border-gray-200 bg-white p-2.5"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <code className="break-all text-xs font-semibold text-gray-900">
                        {pkg.actr_type}
                      </code>
                      <ManagementStatus tone="neutral">{pkg.runtime}</ManagementStatus>
                    </div>
                    <div className="mt-1 space-y-0.5 text-xs text-gray-500">
                      <div className="truncate font-mono" title={pkg.href}>
                        URL: {pkg.href}
                      </div>
                      <div className="truncate font-mono" title={pkg.sha256}>
                        SHA-256: {pkg.sha256}
                      </div>
                    </div>
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}
        <div className="flex justify-end">
          <button type="button" className={managementButton.secondary} disabled={loading} onClick={onClose}>
            Close
          </button>
        </div>
      </div>
    </ManagementDialog>
  );
}

export function ActrPublishers() {
  const [publishers, setPublishers] = useState<ActrPublisherSource[] | null>(null);
  const [localPackageCount, setLocalPackageCount] = useState<number | null>(null);
  const [canWrite, setCanWrite] = useState(false);
  const [error, setError] = useState("");
  const [editing, setEditing] = useState<ActrPublisherSource | null | undefined>();
  const [deleting, setDeleting] = useState<ActrPublisherSource | null>(null);
  const [removing, setRemoving] = useState(false);
  const [browsing, setBrowsing] = useState<ActrPublisherSource | null>(null);
  const [browsedPackages, setBrowsedPackages] = useState<PublishedPackage[] | null>(null);
  const [browsingLoading, setBrowsingLoading] = useState(false);
  const [browsingError, setBrowsingError] = useState("");
  const [counts, setCounts] = useState<Record<string, number>>({});
  const browseRevisionRef = useRef(0);

  useEffect(() => {
    let active = true;
    Promise.all([
      api.listActrPublishers(),
      api.getCapabilities(),
      api.listPublishedPackages().catch(() => null),
    ])
      .then(([items, caps, published]) => {
        if (!active) return;
        setPublishers(items);
        setCanWrite(caps.realm_writes_enabled);
        if (published) {
          let localCount = 0;
          for (const pkg of published) {
            if (!pkg.source_id || pkg.source_id === "local") {
              localCount += 1;
            }
          }
          setLocalPackageCount(localCount);
        }
      })
      .catch((err) => {
        if (active) setError(err instanceof Error ? err.message : "Could not load Actr Publishers.");
      });
    return () => {
      active = false;
      browseRevisionRef.current += 1;
    };
  }, []);

  const rows = publishers ?? [];
  const pagination = usePagination(rows, 20);

  function handleSaved(saved: ActrPublisherSource) {
    setPublishers((items) =>
      [saved, ...(items ?? []).filter((item) => item.id !== saved.id)].sort(
        (a, b) => b.created_at - a.created_at || a.name.localeCompare(b.name),
      ),
    );
    if (typeof saved.package_count === "number") {
      setCounts((prev) => ({ ...prev, [saved.id]: saved.package_count! }));
    }
    setEditing(undefined);
  }

  async function handleRemove() {
    if (!deleting) return;
    setRemoving(true);
    setError("");
    try {
      await api.deleteActrPublisher(deleting.id);
      setPublishers((items) => items?.filter((item) => item.id !== deleting.id) ?? null);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not remove Actr Publisher.");
    } finally {
      setRemoving(false);
      setDeleting(null);
    }
  }

  async function browsePublisher(publisher: ActrPublisherSource) {
    const revision = ++browseRevisionRef.current;
    setBrowsing(publisher);
    setBrowsingLoading(true);
    setBrowsingError("");
    setBrowsedPackages(null);
    try {
      const items = await api.listActrPublisherPackages(publisher.id);
      if (browseRevisionRef.current !== revision) return;
      setBrowsedPackages(items);
      setCounts((prev) => ({ ...prev, [publisher.id]: items.length }));
    } catch (err) {
      if (browseRevisionRef.current !== revision) return;
      setBrowsingError(err instanceof Error ? err.message : "Could not fetch packages.");
    } finally {
      if (browseRevisionRef.current === revision) {
        setBrowsingLoading(false);
      }
    }
  }

  return (
    <ApplicationPublisherLayout
      description="Configure Actr Publisher addresses used to select .actr packages when creating templates and apps."
      headerActions={
        <button
          type="button"
          className={managementButton.primary}
          disabled={!canWrite}
          onClick={() => setEditing(null)}
        >
          <Plus className="h-4 w-4" />
          Add Actr Publisher
        </button>
      }
    >
      {error && (
        <p role="alert" className="text-sm text-red-700">
          {error}
        </p>
      )}

      <div className={managementCard + " flex flex-wrap items-center justify-between gap-3 px-4 py-3 text-sm"}>
        <div className="space-y-0.5">
          <div className="flex items-center gap-2">
            <span className="font-medium text-gray-900">Local Actr Publisher</span>
            <ManagementStatus tone="info">Built-in</ManagementStatus>
          </div>
          <p className="text-xs text-gray-500">
            Packages signed and published on this Loran node are always available for selection.
          </p>
        </div>
        <span className="text-xs font-medium text-gray-700 tabular-nums">
          {localPackageCount === null ? "—" : `${localPackageCount} package${localPackageCount === 1 ? "" : "s"}`}
        </span>
      </div>

      {publishers && (
        <div className={managementCard + " overflow-hidden"}>
          <ManagementTable
            label="Actr Publishers"
            columns={["Name", "Actr Publisher URL", "Packages", "Added", "Actions"]}
          >
            {pagination.pagedItems.map((item) => (
              <tr key={item.id} className={managementRow}>
                <td className={managementCell + " font-medium text-gray-900"}>{item.name}</td>
                <td className={managementCell + " font-mono text-xs text-gray-700 break-all"}>
                  {item.url}
                </td>
                <td className={managementCell + " tabular-nums text-gray-700"}>
                  {counts[item.id] ?? item.package_count ?? "—"}
                </td>
                <td className={managementCell + " whitespace-nowrap text-gray-600"}>
                  {new Date(item.created_at * 1000).toLocaleDateString()}
                </td>
                <td className={managementCell}>
                  <div className="flex flex-wrap gap-2">
                    <button
                      type="button"
                      className={managementButton.secondary}
                      onClick={() => void browsePublisher(item)}
                    >
                      Packages
                    </button>
                    <button
                      type="button"
                      className={managementButton.secondary}
                      disabled={!canWrite}
                      onClick={() => setEditing(item)}
                    >
                      Edit
                    </button>
                    <button
                      type="button"
                      className={managementButton.danger}
                      disabled={!canWrite}
                      onClick={() => setDeleting(item)}
                    >
                      Remove
                    </button>
                  </div>
                </td>
              </tr>
            ))}
            {rows.length === 0 && (
              <tr>
                <td colSpan={5} className={managementCell + " text-gray-500"}>
                  No external Actr Publishers added yet. Add one to select remote .actr packages when creating templates or apps.
                </td>
              </tr>
            )}
          </ManagementTable>
          <TablePagination
            label="Actr Publishers pagination"
            page={pagination.page}
            pageSize={pagination.pageSize}
            totalItems={pagination.totalItems}
            totalPages={pagination.totalPages}
            onPageChange={pagination.setPage}
            onPageSizeChange={pagination.setPageSize}
          />
        </div>
      )}

      {editing !== undefined && (
        <PublisherEditorDialog
          existing={editing}
          onClose={() => setEditing(undefined)}
          onSaved={handleSaved}
        />
      )}

      {browsing && (
        <PublisherPackagesDialog
          publisher={browsing}
          packages={browsedPackages}
          loading={browsingLoading}
          error={browsingError}
          onRefresh={() => void browsePublisher(browsing)}
          onClose={() => {
            browseRevisionRef.current += 1;
            setBrowsingLoading(false);
            setBrowsing(null);
          }}
        />
      )}

      <ConfirmModal
        isOpen={Boolean(deleting)}
        title="Remove Actr Publisher"
        message={
          <>
            Remove <strong>{deleting?.name}</strong> ({deleting?.url}) from Actr Publishers?
          </>
        }
        confirmLabel="Remove"
        isDestructive
        loading={removing}
        onConfirm={() => void handleRemove()}
        onCancel={() => setDeleting(null)}
      />
    </ApplicationPublisherLayout>
  );
}
