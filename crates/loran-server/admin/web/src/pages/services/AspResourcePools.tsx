import { useRef, useState, type FormEvent, type ReactNode } from "react";
import { Check, Copy, Plus } from "lucide-react";
import { api, type AspInventory } from "../../lib/api";
import { formatAspResources } from "../../lib/asp-resources";
import { cn, copyText } from "../../lib/utils";
import { ManagementDialog } from "../../components/ui/ManagementDialog";
import {
  ManagementStatus,
  managementButton,
  managementCard,
  managementCell,
  managementRow,
  ManagementTable,
} from "../../components/ui/ManagementControls";
import type { Dashboard, Pool } from "./asp-management-types";
import {
  ActionFeedback,
  field,
  type FeedbackProps,
  type Run,
} from "./asp-ui-common";

function size(bytes: number) {
  return (
    (bytes / 1024 ** 3).toLocaleString(undefined, {
      maximumFractionDigits: 2,
    }) + " GiB"
  );
}

function poolSummary(pool: Pool) {
  const cluster = pool.capacity.kubernetes;
  if (!cluster)
    return pool.capacity.backend === "kubernetes"
      ? "Awaiting inventory"
      : pool.capacity.backend === "macos" ? "macOS" : "Linux VM";
  const groups = Object.values(cluster.architectures);
  const total = groups.reduce((sum, group) => sum + group.nodes, 0);
  const ready = groups.reduce((sum, group) => sum + group.ready.nodes, 0);
  return `${pool.online ? "" : "Last report · "}${ready} / ${total} Ready nodes`;
}

function poolStatus(pool: Pool) {
  if (!pool.online)
    return <ManagementStatus tone="danger">Offline</ManagementStatus>;
  if (!pool.enabled)
    return <ManagementStatus tone="warning">Placement paused</ManagementStatus>;
  if (pool.fresh_asp && !pool.assigned_service_id && !pool.capacity.storage_bytes)
    return <ManagementStatus tone="warning">Storage unavailable</ManagementStatus>;
  if (pool.fresh_asp && !pool.assigned_service_id)
    return <ManagementStatus tone="neutral">Unassigned</ManagementStatus>;
  if (pool.fresh_asp && !pool.ready_for_tasks)
    return <ManagementStatus tone="warning">Waiting for boot approval or Broker</ManagementStatus>;
  return <ManagementStatus tone="success">Ready</ManagementStatus>;
}

export function AspResourcePools({
  dashboard,
  inventory,
  busy,
  writesEnabled,
  run,
  guide,
  error,
  notice,
  clearFeedback,
}: {
  dashboard: Dashboard | null;
  inventory: AspInventory | null;
  busy: boolean;
  writesEnabled: boolean;
  run: Run;
  guide: ReactNode;
} & FeedbackProps) {
  const [adding, setAdding] = useState(false);
  const [invitation, setInvitation] = useState("");
  const [copyStatus, setCopyStatus] = useState<
    "idle" | "copying" | "copied" | "failed"
  >("idle");
  const copyAttempt = useRef(0);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const selected = dashboard?.pools.find((pool) => pool.id === selectedId);
  const selectedBudget = inventory?.pools.find((pool) => pool.id === selectedId);

  function closeAddDialog() {
    clearFeedback();
    copyAttempt.current++;
    setCopyStatus("idle");
    setInvitation("");
    setAdding(false);
  }

  async function copyInvitation() {
    const attempt = ++copyAttempt.current;
    setCopyStatus("copying");
    try {
      await copyText(invitation);
      if (attempt === copyAttempt.current) setCopyStatus("copied");
    } catch {
      if (attempt === copyAttempt.current) setCopyStatus("failed");
    }
  }
  async function invite(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const name = String(new FormData(event.currentTarget).get("name")).trim();
    if (!name) return;
    await run(async () => {
      const result = await api.aspManagement<{ invitation: string }>(
        "/invitations",
        { name },
      );
      setInvitation(result.invitation);
    }, "Invitation created. It expires in 10 minutes.");
  }
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <h2 className="font-semibold text-gray-900">Resource pools</h2>
          <p className="mt-1 text-sm text-gray-500">
            Connect an Agent, inspect its reported capacity and enable
            placement.
          </p>
        </div>
        <button
          type="button"
          className={managementButton.primary}
          disabled={busy || !writesEnabled}
          onClick={() => {
            clearFeedback();
            setCopyStatus("idle");
            setInvitation("");
            setAdding(true);
          }}
        >
          <Plus size={16} /> Add resource pool
        </button>
      </div>
      <section className={managementCard + " overflow-hidden"}>
        <ManagementTable
          label="Resource pools"
          columns={[
            "Name",
            "Backend",
            "Observed",
            "Deployment budget",
            "Status",
            "",
          ]}
        >
          {(dashboard?.pools ?? []).map((pool) => (
            <tr key={pool.id} className={managementRow}>
              <td className={managementCell}>
                <span className="font-medium text-gray-900">{pool.name}</span>
              </td>
              <td className={managementCell}>
                <div className="capitalize">{pool.capacity.backend}</div>
                <div className="mt-1 text-xs text-gray-500">
                  {pool.capacity.profiles.join(", ") || "No profiles reported"}
                </div>
              </td>
              <td className={managementCell}>{poolSummary(pool)}</td>
              <td className={managementCell}>
                {formatAspResources(pool.capacity)}
              </td>
              <td className={managementCell}>{poolStatus(pool)}</td>
              <td className={managementCell}>
                <button
                  type="button"
                  className={managementButton.secondary}
                  onClick={() => {
                    clearFeedback();
                    setSelectedId(pool.id);
                  }}
                >
                  Details
                </button>
              </td>
            </tr>
          ))}
          {dashboard && dashboard.pools.length === 0 && (
            <tr>
              <td colSpan={6} className={managementCell + " text-gray-500"}>
                No resource pools yet. Create an invitation to connect an Agent.
              </td>
            </tr>
          )}
          {!dashboard && (
            <tr>
              <td colSpan={6} className={managementCell + " text-gray-500"}>
                Loading resource pools…
              </td>
            </tr>
          )}
        </ManagementTable>
      </section>
      {guide}
      {adding && (
        <ManagementDialog
          title="Add resource pool"
          busy={busy}
          onClose={() => {
            clearFeedback();
            closeAddDialog();
          }}
        >
          {!invitation ? (
            <form
              className="space-y-4 text-sm"
              onSubmit={(event) => void invite(event)}
            >
              <ActionFeedback error={error} notice={notice} />
              <p className="text-gray-600">
                Create a one-time invitation, then configure and start the Agent
                on your VM or Kubernetes cluster.
              </p>
              <label className="block">
                Resource pool name
                <input
                  className={field}
                  name="name"
                  maxLength={128}
                  required
                  disabled={busy}
                />
              </label>
              <div className="flex justify-end gap-2">
                <button
                  type="button"
                  className={managementButton.secondary}
                  disabled={busy}
                  onClick={closeAddDialog}
                >
                  Cancel
                </button>
                <button className={managementButton.primary} disabled={busy}>
                  Create invitation
                </button>
              </div>
            </form>
          ) : (
            <div className="space-y-4 text-sm">
              <p>
                Save this one-time invitation for the Agent. It expires in 10
                minutes.
              </p>
              <code className="block break-all select-all rounded-lg bg-gray-50 p-3">
                {invitation}
              </code>
              {copyStatus === "copied" && (
                <p role="status" className="text-green-700">
                  Invitation copied to clipboard.
                </p>
              )}
              {copyStatus === "failed" && (
                <p role="alert" className="text-red-700">
                  Could not copy. Select the invitation above and copy it
                  manually.
                </p>
              )}
              <div className="flex justify-end gap-2">
                <button
                  type="button"
                  className={cn(
                    managementButton.secondary,
                    copyStatus === "copied" &&
                      "border-green-300 bg-green-50 text-green-700 hover:bg-green-100",
                    "active:scale-[0.98]",
                  )}
                  disabled={copyStatus === "copying"}
                  onClick={() => void copyInvitation()}
                >
                  {copyStatus === "copied" ? (
                    <Check size={16} aria-hidden="true" />
                  ) : (
                    <Copy size={16} aria-hidden="true" />
                  )}
                  {copyStatus === "copied"
                    ? "Copied"
                    : copyStatus === "copying"
                      ? "Copying…"
                      : "Copy invitation"}
                </button>
                <button
                  type="button"
                  className={managementButton.primary}
                  onClick={closeAddDialog}
                >
                  Done
                </button>
              </div>
            </div>
          )}
        </ManagementDialog>
      )}
      {selected && (
        <ManagementDialog
          title={selected.name}
          busy={busy}
          onClose={() => {
            clearFeedback();
            setSelectedId(null);
          }}
        >
          <div className="space-y-4 text-sm">
            <ActionFeedback error={error} notice={notice} />
            <div className="flex items-center gap-2">
              {poolStatus(selected)}{" "}
              <span className="text-gray-500">{poolSummary(selected)}</span>
            </div>
            <dl className="space-y-3">
              <div>
                <dt className="font-medium text-gray-500">Pool ID</dt>
                <dd className="break-all font-mono text-xs">{selected.id}</dd>
              </div>
              <div>
                <dt className="font-medium text-gray-500">
                  Backend and architecture
                </dt>
                <dd>
                  {selected.capacity.backend} · {selected.capacity.architecture}
                </dd>
              </div>
              <div>
                <dt className="font-medium text-gray-500">Workload profiles</dt>
                <dd className="break-words">
                  {selected.capacity.profiles.join(", ") || "None reported"}
                </dd>
              </div>
              <div>
                <dt className="font-medium text-gray-500">
                  ASP deployment budget
                </dt>
                <dd>
                  {selected.capacity.cpu_millis / 1000} vCPU ·{" "}
                  {size(selected.capacity.memory_bytes)} memory ·{" "}
                  {size(selected.capacity.storage_bytes)} storage
                </dd>
                <dd className="mt-1 text-xs text-gray-500">
                  Budget configured for ASP, not the total capacity of the host
                  or cluster.
                </dd>
              </div>
              <div>
                <dt className="font-medium text-gray-500">Storage class</dt>
                <dd>{selected.capacity.storage_class ?? "—"}</dd>
              </div>
              {selectedBudget && <>
                <div><dt className="font-medium text-gray-500">Allocated ASP budget</dt><dd>{formatAspResources(selectedBudget.allocated)}</dd></div>
                <div><dt className="font-medium text-gray-500">Available ASP budget</dt><dd>{formatAspResources(selectedBudget.available)}</dd></div>
                {(selectedBudget.allocated.cpu_millis > selectedBudget.budget.cpu_millis || selectedBudget.allocated.memory_bytes > selectedBudget.budget.memory_bytes || selectedBudget.allocated.storage_bytes > selectedBudget.budget.storage_bytes) &&
                  <div role="status" className="text-amber-800">Allocated budget exceeds the current pool budget.</div>}
              </>}
            </dl>
            {selected.capacity.kubernetes && (
              <div className="rounded-lg bg-gray-50 p-3">
                <h3 className="font-medium">Observed cluster</h3>
                {Object.entries(selected.capacity.kubernetes.architectures).map(
                  ([arch, group]) => (
                    <p key={arch} className="mt-1 text-gray-600">
                      {arch}: {group.ready.nodes} / {group.nodes} Ready nodes ·{" "}
                      {group.ready.cpu_millis / 1000} vCPU ·{" "}
                      {size(group.ready.memory_bytes)} allocatable
                    </p>
                  ),
                )}
                <p className="mt-1 text-gray-600">
                  {selected.capacity.kubernetes.eligible.nodes} nodes match ASP
                  placement.
                </p>
              </div>
            )}
            <div className="flex justify-end">
              <button
                type="button"
                className={managementButton.secondary}
                disabled={busy || !writesEnabled}
                onClick={() =>
                  void run(
                    () =>
                      api.aspManagement(`/pools/${selected.id}/enable`, {
                        enabled: !selected.enabled,
                      }),
                    selected.enabled
                      ? "Placement paused."
                      : "Placement enabled.",
                  )
                }
              >
                {selected.enabled ? "Pause placement" : "Enable placement"}
              </button>
            </div>
          </div>
        </ManagementDialog>
      )}
    </div>
  );
}
