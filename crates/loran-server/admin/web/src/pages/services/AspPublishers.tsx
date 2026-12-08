import { useRef, useState, type FormEvent } from "react";
import { Plus } from "lucide-react";
import { api } from "../../lib/api";
import { ManagementDialog } from "../../components/ui/ManagementDialog";
import {
  managementButton,
  managementCard,
  managementCell,
  managementRow,
  ManagementTable,
} from "../../components/ui/ManagementControls";
import type {
  Dashboard,
  Publisher,
  PublisherRelease,
} from "./asp-management-types";
import {
  ActionFeedback,
  field,
  type FeedbackProps,
  type Run,
} from "./asp-ui-common";

export function AspPublishers({
  dashboard,
  busy,
  run,
  error,
  notice,
  clearFeedback,
}: { dashboard: Dashboard | null; busy: boolean; run: Run } & FeedbackProps) {
  const [adding, setAdding] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [releases, setReleases] = useState<PublisherRelease[] | null>(null);
  const [releaseError, setReleaseError] = useState("");
  const [loading, setLoading] = useState(false);
  const [confirmRemoval, setConfirmRemoval] = useState(false);
  const loadRevision = useRef(0);
  const selected = dashboard?.publishers.find(
    (publisher) => publisher.id === selectedId,
  );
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
      setAdding(false);
    }, "Publisher added.");
  }
  async function updateToken(
    event: FormEvent<HTMLFormElement>,
    publisher: Publisher,
  ) {
    event.preventDefault();
    const form = event.currentTarget;
    const token = String(new FormData(form).get("token"));
    await run(async () => {
      await api.aspManagement(
        `/publishers/${encodeURIComponent(publisher.id)}/token`,
        { token },
      );
      form.reset();
      setReleases(null);
    }, "Publisher token updated.");
  }
  async function browse(id: string) {
    const revision = ++loadRevision.current;
    setLoading(true);
    setReleaseError("");
    setReleases(null);
    try {
      const data = await api.aspManagement<PublisherRelease[]>(
        `/publishers/${encodeURIComponent(id)}/packages`,
      );
      if (revision === loadRevision.current) setReleases(data);
    } catch (cause) {
      if (revision === loadRevision.current)
        setReleaseError(
          cause instanceof Error
            ? cause.message
            : "Could not load Publisher releases.",
        );
    } finally {
      if (revision === loadRevision.current) setLoading(false);
    }
  }
  function closeDetails() {
    clearFeedback();
    loadRevision.current++;
    setSelectedId(null);
    setReleases(null);
    setReleaseError("");
    setLoading(false);
    setConfirmRemoval(false);
  }

  async function removePublisher(publisher: Publisher) {
    await run(async () => {
      await api.removeAspPublisher(publisher.id);
      closeDetails();
    }, "Publisher removed.");
  }
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <h2 className="font-semibold text-gray-900">Publishers</h2>
          <p className="mt-1 text-sm text-gray-500">
            Connect external actr publishers and manage their access tokens.
          </p>
        </div>
        <button
          type="button"
          className={managementButton.primary}
          onClick={() => {
            clearFeedback();
            setAdding(true);
          }}
        >
          <Plus size={16} /> Add Publisher
        </button>
      </div>
      <section className={managementCard + " overflow-hidden"}>
        <ManagementTable
          label="actr publishers"
          columns={["Name", "Origin", "Verification key", ""]}
        >
          {(dashboard?.publishers ?? []).map((publisher) => (
            <tr key={publisher.id} className={managementRow}>
              <td className={managementCell + " font-medium text-gray-900"}>
                {publisher.name}
              </td>
              <td className={managementCell}>{publisher.url}</td>
              <td className={managementCell}>
                <code className="text-xs">{publisher.key_id}</code>
              </td>
              <td className={managementCell}>
                <button
                  type="button"
                  className={managementButton.secondary}
                  onClick={() => {
                    clearFeedback();
                    setSelectedId(publisher.id);
                  }}
                >
                  Details
                </button>
              </td>
            </tr>
          ))}
          {dashboard && !dashboard.publishers.length && (
            <tr>
              <td colSpan={4} className={managementCell + " text-gray-500"}>
                No external Publishers added. The local actr publisher is
                available when preparing a Service.
              </td>
            </tr>
          )}
          {!dashboard && (
            <tr>
              <td colSpan={4} className={managementCell + " text-gray-500"}>
                Loading Publishers…
              </td>
            </tr>
          )}
        </ManagementTable>
      </section>
      {adding && (
        <ManagementDialog
          title="Add Publisher"
          busy={busy}
          onClose={() => {
            clearFeedback();
            setAdding(false);
          }}
        >
          <form
            className="space-y-4 text-sm"
            onSubmit={(event) => void addPublisher(event)}
          >
            <ActionFeedback error={error} notice={notice} />
            <label className="block">
              Name
              <input
                className={field}
                name="name"
                maxLength={128}
                required
                disabled={busy}
              />
            </label>
            <label className="block">
              HTTPS origin
              <input
                className={field}
                name="url"
                type="url"
                placeholder="https://publisher.example"
                required
                disabled={busy}
              />
            </label>
            <label className="block">
              Ed25519 public key (Base64)
              <input
                className={field}
                name="public_key"
                required
                disabled={busy}
              />
            </label>
            <label className="block">
              Publisher access token (optional)
              <input
                className={field}
                name="token"
                type="password"
                autoComplete="new-password"
                disabled={busy}
              />
            </label>
            <p className="text-gray-500">
              The public key verifies packages. The token grants read-only
              access when required by the Publisher.
            </p>
            <div className="flex justify-end gap-2">
              <button
                type="button"
                className={managementButton.secondary}
                disabled={busy}
                onClick={() => setAdding(false)}
              >
                Cancel
              </button>
              <button className={managementButton.primary} disabled={busy}>
                Add Publisher
              </button>
            </div>
          </form>
        </ManagementDialog>
      )}
      {selected && (
        <ManagementDialog
          title={selected.name}
          busy={busy}
          onClose={closeDetails}
        >
          <div className="space-y-4 text-sm">
            <ActionFeedback error={error} notice={notice} />
            <dl className="space-y-2">
              <div>
                <dt className="font-medium text-gray-500">Origin</dt>
                <dd className="break-all">{selected.url}</dd>
              </div>
              <div>
                <dt className="font-medium text-gray-500">
                  Verification key ID
                </dt>
                <dd className="break-all font-mono text-xs">
                  {selected.key_id}
                </dd>
              </div>
            </dl>
            <form
              className="space-y-2 border-t border-gray-100 pt-4"
              onSubmit={(event) => void updateToken(event, selected)}
            >
              <label className="block">
                Update access token
                <input
                  className={field}
                  name="token"
                  type="password"
                  autoComplete="new-password"
                  placeholder="New access token"
                  disabled={busy}
                />
              </label>
              <button
                type="submit"
                className={managementButton.secondary}
                disabled={busy}
              >
                Update token
              </button>
            </form>
            <div className="border-t border-gray-100 pt-4">
              <button
                type="button"
                className={managementButton.secondary}
                disabled={loading || busy}
                onClick={() => void browse(selected.id)}
              >
                {loading ? "Loading packages…" : "Browse packages"}
              </button>
              {releaseError && (
                <p role="alert" className="mt-2 text-red-700">
                  {releaseError}
                </p>
              )}
              {releases && (
                <div className="mt-3 max-h-60 overflow-y-auto rounded-lg bg-gray-50 p-3">
                  <p className="mb-2 font-medium">{releases.length} releases</p>
                  {releases.length ? (
                    <ul className="space-y-2">
                      {releases.map((release) => (
                        <li key={release.sha256}>
                          <div className="break-all">{release.type}</div>
                          <div className="text-xs text-gray-500">
                            {release.profile} · {release.sha256.slice(0, 12)}
                          </div>
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="text-gray-500">No releases available.</p>
                  )}
                </div>
              )}
            </div>
            <div className="space-y-3 border-t border-gray-100 pt-4">
              <h3 className="font-medium text-gray-900">Remove Publisher</h3>
              <p className="text-gray-600">
                This removes the connection and its saved token from ASP.
                Prepared Services and running workloads remain. Add the
                Publisher again to browse or prepare more packages.
              </p>
              {confirmRemoval ? (
                <div className="space-y-3 rounded-lg border border-red-200 bg-red-50 p-3">
                  <p className="text-red-800">
                    Remove {selected.name} from ASP?
                  </p>
                  <div className="flex flex-wrap gap-2">
                    <button
                      type="button"
                      className={managementButton.danger}
                      disabled={busy}
                      onClick={() => void removePublisher(selected)}
                    >
                      Confirm removal
                    </button>
                    <button
                      type="button"
                      className={managementButton.secondary}
                      disabled={busy}
                      onClick={() => setConfirmRemoval(false)}
                    >
                      Cancel
                    </button>
                  </div>
                </div>
              ) : (
                <button
                  type="button"
                  className={managementButton.danger}
                  disabled={busy}
                  onClick={() => setConfirmRemoval(true)}
                >
                  Remove Publisher
                </button>
              )}
            </div>
          </div>
        </ManagementDialog>
      )}
    </div>
  );
}
