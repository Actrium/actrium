import type { AspResources } from "./api";

const MiB = 1024 * 1024;

export function formatAspResources(resources: AspResources): string {
  return [
    `${resources.cpu_millis}m CPU`,
    `${Math.ceil(resources.memory_bytes / MiB)} MiB memory`,
    `${Math.ceil(resources.storage_bytes / MiB)} MiB storage`,
  ].join(" · ");
}
