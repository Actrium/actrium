import { useEffect, useRef, useState, type FormEvent } from "react";
import { Check, Copy } from "lucide-react";
import { ServicePageLayout } from "../components/layout/ServicePageLayout";
import { poolPackageLabels as labels } from "../lib/pool-package-labels";
import { ManagementDialog } from "../components/ui/ManagementDialog";
import { ManagementStatus, ManagementTable, managementButton, managementCard, managementCell, managementRow } from "../components/ui/ManagementControls";
import { TablePagination, usePagination } from "../components/ui/TablePagination";
import { PoolPackageDialog } from "./PoolPackageDialog";
import { api, type AspInventory, type PublisherRelease } from "../lib/api";
import { copyText } from "../lib/utils";

const releaseStatus = {
  pending_review: "Pending review",
  approved: "Approved",
  signed: "Signed",
} as const;

function relativePath(file: File): string {
  const path = file.webkitRelativePath;
  return path ? path.slice(path.indexOf("/") + 1) : file.name;
}

function download(blob: Blob, filename: string) {
  const href = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = href;
  link.download = filename;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(href), 1000);
}

function UploadDialog({ onClose, onUploaded }: {
  onClose: () => void;
  onUploaded: (release: PublisherRelease) => void;
}) {
  const [files, setFiles] = useState<File[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const manifest = files.find((file) => relativePath(file) === "manifest.toml");

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (!manifest) return;
    setBusy(true);
    setError("");
    try {
      const required = await api.checkPublisherManifest(manifest);
      const available = new Map(files.map((file) => [relativePath(file), file]));
      const form = new FormData();
      form.append("manifest.toml", manifest);
      for (const path of required) {
        const file = available.get(path);
        if (!file) throw Error(`Missing required file: ${path}`);
        form.append("path", path);
        form.append("file", file);
      }
      onUploaded(await api.uploadPublisherRelease(form));
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <ManagementDialog title="Upload signing files" busy={busy} onClose={onClose}>
      <form onSubmit={submit} className="space-y-4">
        <label className="grid gap-2 text-sm font-medium text-gray-700">
          Release folder
          <input
            type="file"
            multiple
            required
            disabled={busy}
            ref={(element) => { if (element) element.webkitdirectory = true; }}
            className="w-full min-w-0 text-gray-600 file:mr-3 file:cursor-pointer file:rounded-lg file:border file:border-gray-300 file:bg-white file:px-3 file:py-2 file:font-medium file:text-gray-700 enabled:hover:file:bg-gray-50 disabled:opacity-50 disabled:file:cursor-not-allowed"
            aria-describedby="signing-upload-help"
            onChange={(event) => { setFiles(Array.from(event.target.files ?? [])); setError(""); }}
          />
        </label>
        <p id="signing-upload-help" className="text-sm text-gray-500">
          Choose a folder with an actr-package/2 manifest.toml and its declared files.
        </p>
        {files.length > 0 && !manifest && <p role="alert" className="text-sm text-red-700">The selected folder needs manifest.toml at its root.</p>}
        {error && <p role="alert" className="text-sm text-red-700">{error}</p>}
        <div className="flex justify-end gap-2">
          <button className={managementButton.secondary} type="button" disabled={busy} onClick={onClose}>Cancel</button>
          <button className={managementButton.primary} type="submit" disabled={busy || !manifest}>{busy ? "Uploading..." : "Submit for review"}</button>
        </div>
      </form>
    </ManagementDialog>
  );
}

function ReviewDialog({ release, onClose, onApproved }: {
  release: PublisherRelease;
  onClose: () => void;
  onApproved: (release: PublisherRelease) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function approve() {
    setBusy(true);
    setError("");
    try {
      onApproved(await api.approvePublisherRelease(release.id));
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <ManagementDialog title="Review release" busy={busy} onClose={onClose}>
      <div className="space-y-4">
        <p className="break-all font-mono text-sm text-gray-900">{release.actr_type}</p>
        <dl className="space-y-2 text-sm">
          <div><dt className="font-medium">Publisher</dt><dd>{release.publisher}</dd></div>
          <div><dt className="font-medium">Workload profile</dt><dd><code>{release.runtime}</code></dd></div>
          <div><dt className="font-medium">Signing key</dt><dd className="break-all font-mono text-xs">{release.signing_key_id}</dd></div>
          <div><dt className="font-medium">Manifest SHA-256</dt><dd className="break-all font-mono text-xs">{release.manifest_sha256}</dd></div>
        </dl>
        {error && <p role="alert" className="text-sm text-red-700">{error}</p>}
        <div className="flex justify-end gap-2">
          <button className={managementButton.secondary} type="button" disabled={busy} onClick={onClose}>Cancel</button>
          <button className={managementButton.primary} type="button" disabled={busy} onClick={() => void approve()}>Approve review</button>
        </div>
      </div>
    </ManagementDialog>
  );
}

function CopyValuePill({
  value,
  display,
  label,
}: {
  value: string;
  display?: string;
  label: string;
}) {
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<number | null>(null);

  useEffect(() => () => {
    if (timerRef.current !== null) window.clearTimeout(timerRef.current);
  }, []);

  async function handleCopy() {
    try {
      await copyText(value);
      setCopied(true);
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null;
        setCopied(false);
      }, 1500);
    } catch {
      // Clipboard may be unavailable.
    }
  }

  return (
    <div className="inline-flex max-w-[220px] items-center gap-1.5 rounded-md border border-gray-200 bg-gray-50 px-2 py-1 font-mono text-xs text-gray-800">
      <span className="truncate" title={value}>
        {display ?? value}
      </span>
      <button
        type="button"
        aria-label={`Copy ${label}`}
        onClick={() => void handleCopy()}
        className="inline-flex shrink-0 items-center gap-0.5 text-[11px] font-sans font-medium text-blue-700 hover:underline"
      >
        {copied ? <Check className="h-3 w-3" /> : <Copy className="h-3 w-3" />}
        {copied ? "Copied" : "Copy"}
      </button>
    </div>
  );
}

export function Packages() {
  const [releases, setReleases] = useState<PublisherRelease[] | null>(null);
  const [inventory, setInventory] = useState<AspInventory>();
  const [registering, setRegistering] = useState(false);
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    api.getAspInventory(controller.signal).then(setInventory).catch(() => {
      if (!controller.signal.aborted && revision) setError(labels.refresh);
    });
    return () => controller.abort();
  }, [revision]);
  const [uploading, setUploading] = useState(false);
  const [reviewing, setReviewing] = useState<PublisherRelease | null>(null);
  const [signing, setSigning] = useState<Set<number>>(() => new Set());
  const [error, setError] = useState("");
  const pagination = usePagination(releases ?? [], 20);

  useEffect(() => {
    let active = true;
    api.listPublisherReleases().then((items) => {
      if (active) setReleases(items);
    }).catch((err) => { if (active) setError(err.message); });
    return () => { active = false; };
  }, []);

  function update(release: PublisherRelease) {
    setReleases((items) => [release, ...(items ?? []).filter((item) => item.id !== release.id)]
      .sort((a, b) => b.id - a.id));
  }

  async function sign(release: PublisherRelease) {
    setSigning((ids) => new Set(ids).add(release.id));
    setError("");
    try {
      update(await api.signPublisherRelease(release.id));
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setSigning((ids) => {
        const next = new Set(ids);
        next.delete(release.id);
        return next;
      });
    }
  }

  async function downloadPackage(id: number) {
    setError("");
    try {
      const { blob, filename } = await api.downloadReleasePackage(id);
      download(blob, filename);
    } catch (err) {
      setError((err as Error).message);
    }
  }

  return (
    <ServicePageLayout
      title="Actr Publisher"
      description="Review signing requests, publish packages and download signed .actr archives."
      headerActions={<div className="flex flex-wrap gap-2">
        {inventory && <button type="button" className={managementButton.secondary} onClick={() => setRegistering(true)}>{labels.register}</button>}
        <button className={managementButton.primary} type="button" disabled={!releases} onClick={() => setUploading(true)}>Upload signing files</button>
      </div>}
    >
      {error && <p role="alert" className="text-sm text-red-700">{error}</p>}
      {releases && (
        <div className={managementCard + " overflow-hidden"}>
          <ManagementTable
            label="Publisher Releases"
            columns={["actr_type", "Download URL", "SHA-256", "Publisher", "Status", "Actions"]}
          >
            {pagination.pagedItems.map((item) => (
              <tr className={managementRow} key={item.id}>
                <td className={managementCell}>
                  <code className="break-all font-mono text-xs font-medium text-gray-900">
                    {item.actr_type}
                  </code>
                </td>
                <td className={managementCell}>
                  {item.published_href ? (
                    <CopyValuePill value={item.published_href} label="download URL" />
                  ) : (
                    <span className="text-gray-400">—</span>
                  )}
                </td>
                <td className={managementCell}>
                  {item.package_sha256 ? (
                    <CopyValuePill
                      value={item.package_sha256}
                      display={`${item.package_sha256.slice(0, 10)}…${item.package_sha256.slice(-6)}`}
                      label="SHA-256"
                    />
                  ) : (
                    <span className="text-gray-400">—</span>
                  )}
                </td>
                <td className={managementCell}>{item.publisher}</td>
                <td className={managementCell}><ManagementStatus tone={item.status === "signed" ? "success" : item.status === "approved" ? "info" : "neutral"}>{releaseStatus[item.status]}</ManagementStatus></td>
                <td className={managementCell}>
                  {item.status === "pending_review" && <button className={managementButton.secondary} type="button" onClick={() => setReviewing(item)}>Review</button>}
                  {item.status === "approved" && (
                    <div className="space-y-1">
                      <button className={managementButton.primary} type="button" disabled={signing.has(item.id) || !item.signing_available} onClick={() => void sign(item)}>
                        {signing.has(item.id) ? "Publishing..." : "Sign and publish"}
                      </button>
                      {!item.signing_available && <p className="text-xs text-gray-500">Publisher signing key required.</p>}
                    </div>
                  )}
                  {item.status === "signed" && (
                    item.package_href ? (
                      <a className={managementButton.secondary} href={item.package_href} onClick={(event) => {
                        event.preventDefault();
                        void downloadPackage(item.id);
                      }}>Download .actr</a>
                    ) : (
                      <button className={managementButton.secondary} type="button" onClick={() => setUploading(true)}>Attach signing files</button>
                    )
                  )}
                </td>
              </tr>
            ))}
            {releases.length === 0 && <tr><td colSpan={6} className={managementCell + " text-gray-500"}>No signing requests yet.</td></tr>}
          </ManagementTable>
          <TablePagination
            label="Publisher Releases pagination"
            page={pagination.page}
            pageSize={pagination.pageSize}
            totalItems={pagination.totalItems}
            totalPages={pagination.totalPages}
            onPageChange={pagination.setPage}
            onPageSizeChange={pagination.setPageSize}
          />
        </div>
      )}
      {!!inventory?.pool_packages?.length && <div className={managementCard + " overflow-hidden"}>
        <ManagementTable label={labels.packages} columns={["actr_type", labels.pool, "SHA-256"]}>
          {inventory.pool_packages.map(({pool_id, artifact}) => (
            <tr className={managementRow} key={pool_id + artifact.sha256}>
              <td className={managementCell}><code className="break-all text-xs">{artifact.actor_type}</code> <ManagementStatus tone="info">{labels.local}</ManagementStatus></td>
              <td className={managementCell}>{inventory.pools.find(pool => pool.id === pool_id)?.name ?? pool_id}</td>
              <td className={managementCell}><CopyValuePill value={artifact.sha256} display={artifact.sha256.slice(0, 12) + "…"} label="SHA-256" /></td>
            </tr>
          ))}
        </ManagementTable>
      </div>}
      {registering && inventory && <PoolPackageDialog pools={inventory.pools} onClose={() => setRegistering(false)}
        onRegistered={() => { setRegistering(false); setRevision(value => value + 1); }} />}
      {uploading && <UploadDialog onClose={() => setUploading(false)} onUploaded={(item) => {
        update(item);
        setUploading(false);
      }} />}
      {reviewing && <ReviewDialog release={reviewing} onClose={() => setReviewing(null)} onApproved={(item) => {
        update(item);
        setReviewing(null);
      }} />}
    </ServicePageLayout>
  );
}
