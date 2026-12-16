import type { AspManagedService } from "./api";

export function aspServiceStatus(service: AspManagedService): string {
  if (service.state === "retiring") return "Cleaning up";
  if (service.state === "pending" && service.actr_id) return "Operation pending";
  if (service.state !== "running") return service.state;
  if (!service.pool_online) return "Resource pool offline";
  if (service.health === "ready") return "Ready";
  if (service.health === "not_ready") return "Not ready";
  return "Health unknown";
}
