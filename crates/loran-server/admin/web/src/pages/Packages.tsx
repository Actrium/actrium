import { useEffect, useState, type FormEvent } from "react";
import { ServicePageLayout } from "../components/layout/ServicePageLayout";
import { ConfirmModal } from "../components/ui/ConfirmModal";
import { ManagementDialog } from "../components/ui/ManagementDialog";
import { ManagementStatus, ManagementTable, managementButton, managementCard, managementCell, managementRow } from "../components/ui/ManagementControls";
import { api, type PublisherRelease } from "../lib/api";
import { copyText } from "../lib/utils";

const tabs = ["Published Packages", "Publisher Releases"] as const;
const releaseStatus = {
  pending_review: "Pending review",
  approved: "Approved",
  published: "Published",
} as const;

function UploadDialog({ onClose, onUploaded }: {
  onClose: () => void;
  onUploaded: (release: PublisherRelease) => void;
}) {
  const [file, setFile] = useState<File | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (!file) return;
    setBusy(true);
    setError("");
    try {
      onUploaded(await api.uploadPublisherRelease(file));
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <ManagementDialog title="Upload package" busy={busy} onClose={onClose}>
      <form onSubmit={submit} className="space-y-4">
        <label className="grid gap-2 text-sm font-medium text-gray-700">
          Candidate .actr package
          <input
            type="file"
            accept=".actr"
            required
            disabled={busy}
            className="w-full min-w-0 text-gray-600 file:mr-3 file:cursor-pointer file:rounded-lg file:border file:border-gray-300 file:bg-white file:px-3 file:py-2 file:font-medium file:text-gray-700 enabled:hover:file:bg-gray-50 disabled:opacity-50 disabled:file:cursor-not-allowed"
            onChange={(event) => setFile(event.target.files?.[0] ?? null)}
          />
        </label>
        <p className="text-sm text-gray-500">Uploaded packages appear in Publisher Releases for review.</p>
        {error && <p role="alert" className="text-sm text-red-700">{error}</p>}
        <div className="flex justify-end gap-2">
          <button className={managementButton.secondary} type="button" disabled={busy} onClick={onClose}>Cancel</button>
          <button className={managementButton.primary} type="submit" disabled={busy || !file}>{busy ? "Uploading..." : "Submit for review"}</button>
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
  async function review(action: "download" | "approve") {
    setBusy(true);
    setError("");
    try {
      if (action === "approve") {
        onApproved(await api.approvePublisherRelease(release.id));
      } else {
        const href = URL.createObjectURL(await api.downloadReleaseCandidate(release.id));
        const link = document.createElement("a");
        link.href = href;
        link.download = `candidate-${release.id}.actr`;
        link.click();
        window.setTimeout(() => URL.revokeObjectURL(href), 1000);
      }
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <ManagementDialog title="Review release" busy={busy} onClose={onClose}>
      <div className="space-y-4">
        <p className="break-all font-mono text-sm text-gray-900">{release.actor_type}</p>
        <dl className="space-y-2 text-sm">
          <div><dt className="font-medium">Publisher</dt><dd>{release.publisher}</dd></div>
          <div><dt className="font-medium">Candidate SHA-256</dt><dd className="break-all font-mono text-xs">{release.candidate_sha256}</dd></div>
        </dl>
        <button className={managementButton.secondary} type="button" disabled={busy} onClick={() => void review("download")}>Download candidate</button>
        {error && <p role="alert" className="text-sm text-red-700">{error}</p>}
        <div className="flex justify-end gap-2">
          <button className={managementButton.secondary} type="button" disabled={busy} onClick={onClose}>Cancel</button>
          <button className={managementButton.primary} type="button" disabled={busy} onClick={() => void review("approve")}>Approve review</button>
        </div>
      </div>
    </ManagementDialog>
  );
}

export function Packages() {
  const [tab, setTab] = useState<(typeof tabs)[number]>(tabs[0]);
  const [releases, setReleases] = useState<PublisherRelease[] | null>(null);
  const [uploading, setUploading] = useState(false);
  const [reviewing, setReviewing] = useState<PublisherRelease | null>(null);
  const [deleting, setDeleting] = useState<PublisherRelease | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");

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

  async function run(action: () => Promise<void>) {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await action();
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  }
  const published = releases?.filter((item) => item.status === "published") ?? [];

  return (
    <ServicePageLayout
      title="Actr Publisher"
      description="Manage published packages and review submissions."
      headerActions={<button className={managementButton.primary} type="button" disabled={!releases || busy} onClick={() => setUploading(true)}>Upload package</button>}
    >
      <div role="group" aria-label="Package views" className="flex gap-5 border-b border-gray-200">
        {tabs.map((item) => (
          <button key={item} type="button" onClick={() => { setTab(item); setNotice(""); }} aria-pressed={item === tab}
            className={item === tab ? "border-b-2 border-blue-600 px-1 pb-2 text-sm font-medium text-blue-700" : "border-b-2 border-transparent px-1 pb-2 text-sm font-medium text-gray-600 hover:text-gray-900"}>
            {item}
          </button>
        ))}
      </div>
      {error && !deleting && <p role="alert" className="text-sm text-red-700">{error}</p>}
      {notice && <p role="status" className="text-sm text-gray-600">{notice}</p>}
      {releases && (
        <div className={managementCard + " overflow-hidden"}>
          {tab === "Published Packages" ? (
            <ManagementTable label={tab} columns={["Package type", "Runtime type", "Size", "Status", "Actions"]}>
              {published.map((item) => (
                <tr className={managementRow} key={item.id}>
                  <td className={managementCell}>
                    <span className="font-medium text-gray-900">{item.actor_type}</span>
                    <code className="block break-all text-xs text-gray-500">{item.published_sha256}</code>
                  </td>
                  <td className={managementCell}><code>{item.runtime}</code></td>
                  <td className={managementCell}>{((item.published_size ?? 0) / 1024).toLocaleString(undefined, { maximumFractionDigits: 1 })} KiB</td>
                  <td className={managementCell}><ManagementStatus tone="success">Published</ManagementStatus></td>
                  <td className={managementCell}>
                    <div className="flex flex-wrap gap-2">
                      {item.href && <a className={managementButton.secondary} href={item.href}>Download</a>}
                      <button className={managementButton.secondary} type="button" disabled={busy} onClick={() => void run(async () => {
                        await copyText(JSON.stringify({ href: item.href, sha256: item.published_sha256, type: item.actor_type }, null, 2));
                        setNotice("Package configuration copied.");
                      })}>Copy config</button>
                      <button className={managementButton.danger} type="button" disabled={busy} onClick={() => { setError(""); setDeleting(item); }}>Delete</button>
                    </div>
                  </td>
                </tr>
              ))}
              {published.length === 0 && <tr><td colSpan={5} className={managementCell + " text-gray-500"}>No published packages yet.</td></tr>}
            </ManagementTable>
          ) : (
            <ManagementTable label={tab} columns={["Candidate package", "Publisher", "Status", "Actions"]}>
              {releases.map((item) => (
                <tr className={managementRow} key={item.id}>
                  <td className={managementCell}><span className="font-medium text-gray-900">{item.actor_type}</span></td>
                  <td className={managementCell}>{item.publisher}</td>
                  <td className={managementCell}><ManagementStatus tone={item.status === "published" ? "success" : item.status === "approved" ? "info" : "neutral"}>{releaseStatus[item.status]}</ManagementStatus></td>
                  <td className={managementCell}>
                    {item.status === "pending_review" && <button className={managementButton.secondary} type="button" disabled={busy} onClick={() => setReviewing(item)}>Review</button>}
                    {item.status === "approved" && (
                      <div className="space-y-1">
                        <button className={managementButton.primary} type="button" disabled={busy || !item.signing_available} onClick={() => void run(async () => {
                          update(await api.publishPublisherRelease(item.id));
                          setTab("Published Packages");
                        })}>Sign and distribute</button>
                        {!item.signing_available && <p className="text-xs text-gray-500">Publisher signing key required.</p>}
                      </div>
                    )}
                    {item.status === "published" && "—"}
                  </td>
                </tr>
              ))}
              {releases.length === 0 && <tr><td colSpan={4} className={managementCell + " text-gray-500"}>No release submissions yet.</td></tr>}
            </ManagementTable>
          )}
        </div>
      )}
      {uploading && <UploadDialog onClose={() => setUploading(false)} onUploaded={(item) => {
        update(item);
        setUploading(false);
        setTab("Publisher Releases");
      }} />}
      {reviewing && <ReviewDialog release={reviewing} onClose={() => setReviewing(null)} onApproved={(item) => {
        update(item);
        setReviewing(null);
      }} />}
      <ConfirmModal
        isOpen={Boolean(deleting)}
        title="Delete package"
        message={error
          ? <span role="alert" className="text-red-700">{error}</span>
          : <>Remove <strong>{deleting?.actor_type}</strong> from distribution?</>}
        confirmLabel="Delete package"
        isDestructive
        loading={busy}
        onConfirm={() => void run(async () => {
          if (!deleting) return;
          await api.deletePublishedPackage(deleting.id);
          setReleases((items) => items?.filter((item) => item.id !== deleting.id) ?? null);
          setDeleting(null);
        })}
        onCancel={() => { setError(""); setDeleting(null); }}
      />
    </ServicePageLayout>
  );
}
