import type { ReactNode } from "react";
import type { AspInventory } from "../../lib/api";
import {
  ManagementStatus,
  managementButton,
  managementCard,
} from "../../components/ui/ManagementControls";
import type { Dashboard } from "./asp-management-types";
import type { TabId } from "./asp-ui-common";

export function AspOverview({
  dashboard,
  inventory,
  guide,
  selectTab,
}: {
  dashboard: Dashboard | null;
  inventory: AspInventory | null;
  guide: ReactNode;
  selectTab: (tab: TabId) => void;
}) {
  const failed =
    dashboard?.operations
      .filter((operation) => operation.phase === "failed")
      .slice(0, 3) ?? [];
  const ready = inventory?.services.filter(
    (service) =>
      service.state === "running" &&
      service.pool_online &&
      service.health === "ready",
  ).length;
  const stats: { label: string; value: string; detail: string; tab: TabId }[] =
    [
      {
        label: "Resource pools",
        value: dashboard
          ? `${dashboard.pools.filter((pool) => pool.online).length} / ${dashboard.pools.length}`
          : "—",
        detail: "Online",
        tab: "pools",
      },
      {
        label: "Publishers",
        value: dashboard ? String(dashboard.publishers.length) : "—",
        detail: "Registered",
        tab: "publishers",
      },
      {
        label: "Prepared Services",
        value: inventory ? String(inventory.prepared_services.length) : "—",
        detail: "Available to Applications",
        tab: "prepared",
      },
      {
        label: "Managed Services",
        value: inventory ? String(inventory.services.length) : "—",
        detail: ready === undefined ? "Loading readiness" : `${ready} ready`,
        tab: "managed",
      },
    ];
  return (
    <div className="space-y-5">
      <div>
        <h2 className="font-semibold text-gray-900">Overview</h2>
        <p className="mt-1 text-sm text-gray-500">
          Prepare Services here, then select them when creating an Application.
        </p>
      </div>
      <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
        {stats.map((item) => (
          <button
            key={item.label}
            type="button"
            className={
              managementCard +
              " p-4 text-left transition-colors hover:border-blue-300 hover:bg-blue-50/30"
            }
            onClick={() => selectTab(item.tab)}
          >
            <span className="block text-sm font-medium text-gray-600">
              {item.label}
            </span>
            <span className="mt-3 block text-2xl font-semibold text-gray-900">
              {item.value}
            </span>
            <span className="mt-1 block text-xs text-gray-500">
              {item.detail}
            </span>
          </button>
        ))}
      </div>
      <section className={managementCard + " p-5"}>
        <div className="flex items-center justify-between gap-3">
          <div>
            <h3 className="font-semibold text-gray-900">
              Recent failed operations
            </h3>
            <p className="mt-1 text-sm text-gray-500">
              Past failures remain visible even if a later operation succeeds.
            </p>
          </div>
          <button
            type="button"
            className={managementButton.secondary}
            onClick={() => selectTab("managed")}
          >
            View Services
          </button>
        </div>
        {dashboard === null ? (
          <p className="mt-4 text-sm text-gray-500">Loading operations…</p>
        ) : failed.length ? (
          <ul className="mt-4 divide-y divide-gray-100">
            {failed.map((op) => (
              <li key={op.id} className="space-y-1 py-3 text-sm">
                <div className="flex flex-wrap items-center gap-2">
                  <ManagementStatus tone="danger">Failed</ManagementStatus>
                  <span className="font-medium">
                    {dashboard.services.find(
                      (service) => service.id === op.service_id,
                    )?.name ?? op.service_id}
                  </span>
                  <span className="text-gray-500">{op.action}</span>
                </div>
                <p className="break-words text-gray-600">
                  {op.detail || "No details available."}
                </p>
              </li>
            ))}
          </ul>
        ) : (
          <p className="mt-4 text-sm text-gray-500">
            No failed operations recorded.
          </p>
        )}
      </section>
      {guide}
    </div>
  );
}
