export interface NodeResources {
  nodes: number;
  cpu_millis: number;
  memory_bytes: number;
}

export interface Pool {
  id: string;
  name: string;
  enabled: boolean;
  online: boolean;
  fresh_asp: boolean;
  assigned_service_id: string | null;
  ready_for_tasks: boolean;
  capacity: {
    backend: string;
    architecture: string;
    cpu_millis: number;
    memory_bytes: number;
    storage_bytes: number;
    storage_class: string | null;
    profiles: string[];
    kubernetes?: {
      architectures: Record<string, { nodes: number; ready: NodeResources }>;
      eligible: NodeResources;
    };
  };
}

export interface Publisher {
  id: string;
  name: string;
  url: string;
  key_id: string;
}

export interface PublisherRelease {
  profile_href?: string;
  signing_key_id: string;
  type: string;
  sha256: string;
  profile: string;
}

export interface DashboardService {
  id: string;
  name: string;
  state: string;
  pool_id: string | null;
  app_id: string | null;
  actr_id: string | null;
  application?: unknown;
  deployment: { open_join: boolean } | null;
  package: {
    name: string;
    profile: string;
    service: { actor_type: string };
    publisher_id: string | null;
  };
}

export interface Operation {
  id: string;
  service_id: string;
  action: string;
  phase: string;
  detail: string;
}

export interface Dashboard {
  pools: Pool[];
  local_publisher?: { name: string; url: string };
  publishers: Publisher[];
  packages: Record<string, { name: string; profile: string }>;
  services: DashboardService[];
  operations: Operation[];
}
