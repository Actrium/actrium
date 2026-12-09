import type { AppInfo, AspManagedService } from "../../lib/api";
import { aspServiceStatus } from "../../lib/asp-services";
import { ManagementStatus, ManagementTable, managementCard, managementCell, managementRow } from "../ui/ManagementControls";
import { TablePagination, usePagination } from "../ui/TablePagination";

export function appAccessStatus(app: AppInfo) {
  if (app.status === "retired") return "Retired";
  if (app.status === "pending") return "Pending";
  return app.enabled ? "Enabled" : "Paused";
}

export function AppTable({ apps, services, onOpen }: { apps: AppInfo[]; services: AspManagedService[]; onOpen: (id: string) => void }) {
  const pagination = usePagination(apps, 20);
  if (!apps.length)
    return <p className={managementCard + " p-6 text-sm text-gray-500"}>No applications yet.</p>;
  const tones = { Enabled: "success", Paused: "warning", Pending: "info", Retired: "neutral" } as const;
  const managed = new Map<string, AspManagedService[]>();
  for (const service of services) {
    const group = managed.get(service.app_id) ?? [];
    group.push(service);
    managed.set(service.app_id, group);
  }
  const columns = ["Application", "App ID", "Access", "Join policy", "Members", "Created"];
  if (managed.size) columns.push("Managed Service");
  return (
    <div className={"overflow-hidden " + managementCard}>
      <ManagementTable label="Applications" columns={columns}>
        {pagination.pagedItems.map((app) => {
          const status = appAccessStatus(app);
          const group = managed.get(app.app_id);
          return (
            <tr key={app.app_id} className={managementRow}>
              <td className={managementCell}>
                <button type="button" onClick={() => onOpen(app.app_id)} className="flex min-h-9 items-center whitespace-nowrap text-left font-medium text-blue-700 hover:underline">
                  {app.display_name || app.app_id}
                </button>
              </td>
              <td className={managementCell + " font-mono text-xs"}>{app.app_id}</td>
              <td className={managementCell}><ManagementStatus tone={tones[status]}>{status}</ManagementStatus></td>
              <td className={managementCell + " whitespace-nowrap"}>{app.policy.membership === "open" ? "Open" : "Invitation required"}</td>
              <td className={managementCell + " whitespace-nowrap tabular-nums"}>{app.active_members} / {app.effective_max_members}</td>
              <td className={managementCell}>{new Date(app.created_at * 1000).toLocaleDateString()}</td>
              {managed.size > 0 && <td className={managementCell}>
                {group ? group.map((service) => (
                  <div key={service.id}>{service.name} · {aspServiceStatus(service)}</div>
                )) : "—"}
              </td>}
            </tr>
          );
        })}
      </ManagementTable>
      <TablePagination
        label="Applications pagination"
        page={pagination.page}
        pageSize={pagination.pageSize}
        totalItems={pagination.totalItems}
        totalPages={pagination.totalPages}
        onPageChange={pagination.setPage}
        onPageSizeChange={pagination.setPageSize}
      />
    </div>
  );
}
