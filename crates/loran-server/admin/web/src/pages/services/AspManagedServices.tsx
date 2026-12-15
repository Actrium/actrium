import { useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { api, type AspInventory, type AspManagedService } from "../../lib/api";
import { aspServiceStatus } from "../../lib/asp-services";
import { ConfirmModal } from "../../components/ui/ConfirmModal";
import { ManagementDialog } from "../../components/ui/ManagementDialog";
import {
  ManagementStatus,
  managementButton,
  managementCard,
  managementCell,
  managementRow,
  ManagementTable,
} from "../../components/ui/ManagementControls";
import type { Dashboard, DashboardService } from "./asp-management-types";
import {
  ActionFeedback,
  field,
  pageSize,
  PageNav,
  type FeedbackProps,
  type Run,
} from "./asp-ui-common";

function serviceTone(
  service: AspManagedService,
): "success" | "warning" | "danger" | "neutral" | "info" {
  if (
    service.state === "failed" ||
    (service.state === "running" && service.health === "not_ready")
  )
    return "danger";
  if (
    service.state === "running" &&
    service.pool_online &&
    service.health === "ready"
  )
    return "success";
  if (service.state === "running") return "warning";
  if (service.state === "stopped") return "neutral";
  return "info";
}

export function AspManagedServices({
  dashboard,
  inventory,
  busy,
  writesEnabled,
  run,
  request,
  error,
  notice,
  clearFeedback,
}: {
  dashboard: Dashboard | null;
  inventory: AspInventory | null;
  busy: boolean;
  writesEnabled: boolean;
  run: Run;
  request: (path: string, body: Record<string, unknown>) => Promise<unknown>;
} & FeedbackProps) {
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [ownerInvite, setOwnerInvite] = useState("");
  const [confirmDelete, setConfirmDelete] = useState<AspManagedService | null>(
    null,
  );
  const all = inventory?.services ?? [];
  const filtered = all.filter((service) =>
    `${service.name} ${service.service_type} ${service.app_id} ${aspServiceStatus(service)}`
      .toLowerCase()
      .includes(query.toLowerCase().trim()),
  );
  const count = Math.max(1, Math.ceil(filtered.length / pageSize));
  const currentPage = Math.min(page, count - 1);
  useEffect(() => {
    if (page !== currentPage) setPage(currentPage);
  }, [page, currentPage]);
  const selected = all.find((service) => service.id === selectedId);
  const detail: DashboardService | undefined = dashboard?.services.find(
    (service) => service.id === selectedId,
  );
  const operations =
    dashboard?.operations.filter(
      (operation) => operation.service_id === selectedId,
    ) ?? [];
  const actions = (["start", "stop", "restart", "delete"] as const).filter(
    (action) =>
      detail &&
      {
        start: ["stopped", "failed"],
        stop: ["running"],
        restart: ["running"],
        delete: ["running", "stopped", "failed"],
      }[action].includes(detail.state) &&
      (action !== "delete" ||
        detail.deployment ||
        (detail.state === "failed" && !detail.application)),
  );
  return (
    <div className="space-y-4">
      <div>
        <h2 className="font-semibold text-gray-900">Managed actrs</h2>
        <p className="mt-1 text-sm text-gray-500">
          Monitor deployed Services and review their operations.
        </p>
      </div>
      <label className="block max-w-sm text-sm text-gray-600">
        Search managed actrs
        <input
          className={field}
          type="search"
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setPage(0);
          }}
          placeholder="Search actr name, type, App ID or status"
        />
      </label>
      <section className={managementCard + " overflow-hidden"}>
        <ManagementTable
          label="Managed actrs"
          columns={["actr", "Status", "Application", "Resource pool", "Actions"]}
        >
          {filtered
            .slice(currentPage * pageSize, (currentPage + 1) * pageSize)
            .map((service) => {
              const item = dashboard?.services.find(
                (record) => record.id === service.id,
              );
              const pool = dashboard?.pools.find(
                (record) => record.id === item?.pool_id,
              );
              return (
                <tr key={service.id} className={managementRow}>
                  <td className={managementCell}>
                    <div className="font-medium text-gray-900">
                      {service.name}
                    </div>
                    <code className="text-xs text-gray-500">
                      {service.service_type}
                    </code>
                  </td>
                  <td className={managementCell}>
                    <ManagementStatus tone={serviceTone(service)}>
                      {aspServiceStatus(service)}
                    </ManagementStatus>
                    {service.health_reason && (
                      <p className="mt-1 max-w-xs break-words text-xs text-gray-500">
                        {service.health_reason}
                      </p>
                    )}
                  </td>
                  <td className={managementCell}>
                    {service.profile_sequence !== null ? (
                      <Link
                        className="text-blue-700 hover:underline"
                        to={"/admin/apps/" + encodeURIComponent(service.app_id)}
                      >
                        {service.app_id}
                      </Link>
                    ) : (
                      <span className="text-gray-500">Waiting for App Profile publication</span>
                    )}
                  </td>
                  <td className={managementCell}>{pool?.name ?? "—"}</td>
                  <td className={managementCell}>
                    <button
                      type="button"
                      className={managementButton.secondary}
                      onClick={() => {
                        clearFeedback();
                        setOwnerInvite("");
                        setSelectedId(service.id);
                      }}
                    >
                      Details
                    </button>
                  </td>
                </tr>
              );
            })}
          {inventory && filtered.length === 0 && (
            <tr>
              <td colSpan={5} className={managementCell + " text-gray-500"}>
                {query
                  ? "No actrs match your search."
                  : "No managed actrs yet. Create an Application with a prepared actr to get started."}
              </td>
            </tr>
          )}
          {!inventory && (
            <tr>
              <td colSpan={5} className={managementCell + " text-gray-500"}>
                Loading managed actrs…
              </td>
            </tr>
          )}
        </ManagementTable>
        <PageNav page={currentPage} count={count} onChange={setPage} />
      </section>
      {selected && (
        <ManagementDialog
          title={selected.name}
          busy={busy}
          onClose={() => {
            clearFeedback();
            setSelectedId(null);
            setOwnerInvite("");
          }}
        >
          <div className="space-y-4 text-sm">
            <ActionFeedback error={error} notice={notice} />
            <div>
              <ManagementStatus tone={serviceTone(selected)}>
                {aspServiceStatus(selected)}
              </ManagementStatus>
              {selected.health_reason && (
                <p className="mt-2 text-gray-600">{selected.health_reason}</p>
              )}
              {selected.detail && (
                <p className="mt-1 break-words text-gray-600">
                  {selected.detail}
                </p>
              )}
            </div>
            <dl className="space-y-3">
              <div>
                <dt className="font-medium text-gray-500">actr type</dt>
                <dd className="break-all">{selected.service_type}</dd>
              </div>
              <div>
                <dt className="font-medium text-gray-500">App ID</dt>
                <dd className="break-all">{selected.app_id}</dd>
              </div>
              <div>
                <dt className="font-medium text-gray-500">Resource pool</dt>
                <dd>
                  {dashboard?.pools.find((pool) => pool.id === detail?.pool_id)
                    ?.name ?? "—"}
                </dd>
              </div>
              <div>
                <dt className="font-medium text-gray-500">Actr ID</dt>
                <dd className="break-all font-mono text-xs">
                  {selected.actr_id ?? "Pending"}
                </dd>
              </div>
              <div>
                <dt className="font-medium text-gray-500">Package SHA-256</dt>
                <dd className="break-all font-mono text-xs">
                  {selected.service_digest}
                </dd>
              </div>
            </dl>
            {(actions.length > 0 ||
              (detail?.state === "running" &&
                detail.deployment?.open_join === false)) && (
              <div className="flex flex-wrap gap-2 border-t border-gray-100 pt-4">
                {actions.map((action) => (
                  <button
                    type="button"
                    key={action}
                    className={
                      action === "delete"
                        ? managementButton.danger
                        : managementButton.secondary
                    }
                    disabled={busy || !writesEnabled}
                    onClick={() => {
                      if (action === "delete") {
                        setConfirmDelete(selected);
                        return;
                      }
                      void run(
                        () =>
                          request(`/services/${selected.id}/actions`, {
                            action,
                          }),
                        `${action[0].toUpperCase() + action.slice(1)} requested.`,
                      );
                    }}
                  >
                    {action[0].toUpperCase() + action.slice(1)}
                  </button>
                ))}
                {detail?.state === "running" &&
                  !selected.agent_redeems_invite &&
                  detail.deployment?.open_join === false && (
                    <button
                      type="button"
                      className={managementButton.secondary}
                      disabled={busy || !writesEnabled}
                      onClick={() =>
                        void run(async () => {
                          const result = await api.aspManagement<{
                            invite: string;
                          }>(`/services/${selected.id}/owner-invite`);
                          setOwnerInvite(result.invite);
                        }, "Owner invitation available.")
                      }
                    >
                      Show owner invitation
                    </button>
                  )}
              </div>
            )}
            {ownerInvite && (
              <code className="block select-all break-all rounded bg-gray-50 p-3">
                {ownerInvite}
              </code>
            )}
            <section className="border-t border-gray-100 pt-4">
              <h3 className="font-semibold text-gray-900">Operations</h3>
              {operations.length ? (
                <ul className="mt-2 max-h-64 divide-y divide-gray-100 overflow-y-auto">
                  {operations.map((operation) => (
                    <li key={operation.id} className="py-2">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-medium capitalize">
                          {operation.action}
                        </span>
                        <ManagementStatus
                          tone={
                            operation.phase === "failed"
                              ? "danger"
                              : operation.phase === "succeeded"
                                ? "success"
                                : "neutral"
                          }
                        >
                          {operation.phase.replace(/_/g, " ")}
                        </ManagementStatus>
                      </div>
                      {operation.detail && (
                        <p className="mt-1 break-words text-gray-600">
                          {operation.detail}
                        </p>
                      )}
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="mt-2 text-gray-500">No operations recorded.</p>
              )}
            </section>
          </div>
        </ManagementDialog>
      )}
      <ConfirmModal
        isOpen={Boolean(confirmDelete)}
        title="Delete managed actr"
        message={
          confirmDelete
            ? `Delete ${confirmDelete.name} and its dedicated data?`
            : ""
        }
        confirmLabel="Delete"
        isDestructive
        loading={busy}
        onCancel={() => setConfirmDelete(null)}
        onConfirm={() => {
          if (!confirmDelete) return;
          const target = confirmDelete;
          setConfirmDelete(null);
          void run(
            () =>
              request(`/services/${target.id}/actions`, {
                action: "delete",
              }),
            "Delete requested.",
          );
        }}
      />
    </div>
  );
}
