import { useEffect, useRef, useState, type FormEvent } from "react";
import { Link } from "react-router-dom";
import { api, type AppConnectionSettings, type AppObservabilityDefaults, type ApplicationTemplate, type AspApplicationRequest, type AspInventory } from "../../lib/api";
import { formatAspResources } from "../../lib/asp-resources";
import { operationId } from "../../lib/utils";
import { ManagementDialog } from "../ui/ManagementDialog";
import { managementButton } from "../ui/ManagementControls";
import { AppConnectionFields, connectionDraft, connectionOverrides } from "./AppConnectionFields";
import { AppObservabilityFields, observabilityDraft, observabilityOverrides, validateObservabilityDraft } from "./AppObservabilityFields";

const field = "w-full rounded-lg border border-gray-300 bg-white px-3 py-2";

export function PreparedApplicationForm({
  onClose,
  onQueued,
  onFailed,
  connectionDefaults,
  observabilityDefaults,
  relayUrl,
}: {
  onClose: () => void;
  onQueued: (serviceId: string) => void;
  onFailed: () => void;
  connectionDefaults?: AppConnectionSettings | null;
  observabilityDefaults?: AppObservabilityDefaults | null;
  relayUrl?: string | null;
}) {
  const [templates, setTemplates] = useState<ApplicationTemplate[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [inventory, setInventory] = useState<AspInventory>();
  const [templateId, setTemplateId] = useState("");
  const [serviceIds, setServiceIds] = useState<Record<string, string>>({});
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [connections, setConnections] = useState(() => connectionDefaults ? connectionDraft(connectionDefaults) : null);
  const [observability, setObservability] = useState(() => observabilityDefaults ? observabilityDraft(observabilityDefaults) : null);
  const attempt = useRef<{ payload: string; id: string } | undefined>(undefined);
  const selected = templates.find((template) => template.id === templateId);
  const selection = selected?.selection;
  const slots = selection ? Object.entries(selection.packages).filter(([ref]) =>
    ref !== selection.front_package).map(([ref, pkg]) => ({
    ref,
    pkg,
    prepared: inventory?.prepared_services.filter((service) =>
      service.service_digest === pkg.sha256 && service.service_type === pkg.type) ?? [],
  })) : [];
  const chosen = slots.map((slot) => slot.prepared.find((item) => item.id === serviceIds[slot.ref]));
  const servicePool = (service: NonNullable<typeof chosen[number]>) => inventory?.pools.find((pool) => pool.id === service.pool_id);
  const selectable = (service: NonNullable<typeof chosen[number]>) => {
    const pool = servicePool(service);
    return Boolean(pool?.online && pool.enabled && pool.profiles.includes(service.profile)
      && (!pool.assigned_service_id || pool.assigned_service_id === service.id)
      && (pool.backend !== "kubernetes" || pool.storage_class)
      && pool.allocated.cpu_millis <= pool.budget.cpu_millis
      && pool.allocated.memory_bytes <= pool.budget.memory_bytes
      && pool.allocated.storage_bytes <= pool.budget.storage_bytes);
  };
  const complete = slots.length > 0 && chosen.every((service) => service && selectable(service));
  const noPreparedServices = loaded && (inventory?.prepared_services.length ?? 0) === 0;

  useEffect(() => {
    const controller = new AbortController();
    void Promise.all([api.listApplicationTemplates(), api.getAspInventory(controller.signal)]).then(
      ([results, current]) => {
        if (controller.signal.aborted) return;
        setTemplates(results);
        setInventory(current);
        setLoaded(true);
      },
      (cause) => {
        if (!controller.signal.aborted) {
          setError(cause.message);
          setLoaded(true);
        }
      },
    );
    return () => controller.abort();
  }, []);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy || !selection || !complete) return;
    if (observability) {
      const observabilityError = validateObservabilityDraft(observability);
      if (observabilityError) {
        setError(observabilityError);
        return;
      }
    }
    const fields = new FormData(event.currentTarget);
    const open = fields.get("membership") === "open";
    const netOverrides = connections && connectionDefaults ? connectionOverrides(connections, connectionDefaults) : undefined;
    const otelOverrides = observability && observabilityDefaults ? observabilityOverrides(observability, observabilityDefaults) : undefined;
    const options: Omit<AspApplicationRequest, "request_id"> = {
      name: String(fields.get("name")).trim(),
      template_id: templateId,
      service_id: serviceIds[selection.primary_package],
      dependency_services: Object.fromEntries(slots.filter(({ ref }) => ref !== selection.primary_package)
        .map(({ ref }) => [ref, serviceIds[ref]])),
      open,
      ...(!open && { use_afp_owner: true }),
      ...(netOverrides ? { connection_overrides: netOverrides } : {}),
      ...(otelOverrides ? { observability: otelOverrides } : {}),
    };
    const payload = JSON.stringify(options);
    const id = attempt.current?.payload === payload ? attempt.current.id : operationId();
    attempt.current = { payload, id };
    setBusy(true);
    setError("");
    try {
      const receipt = await api.createAspApplication({ ...options, request_id: id });
      onQueued(receipt.service_id);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Application creation failed.");
      onFailed();
      void api.getAspInventory().then((current) => {
        setInventory(current);
        if (current.pending_applications.some((item) => item.operation_id === id && (item.creation_failed || item.canceled))) {
          attempt.current = undefined;
        }
      }, () => undefined);
    } finally {
      setBusy(false);
    }
  }

  return (
    <ManagementDialog title="Create app" busy={busy} onClose={onClose}>
      <form className="space-y-3 text-sm" onSubmit={(event) => void submit(event)}>
        {noPreparedServices && (
          <div className="rounded-lg border border-amber-200 bg-amber-50 p-3 text-amber-950">
            <p>No prepared actrs are available in ASP yet.</p>
            <Link
              to="/admin/services/asp?tab=prepared"
              onClick={onClose}
              className="mt-1 inline-block font-medium text-blue-700 hover:underline"
            >
              Prepare actr in ASP →
            </Link>
          </div>
        )}
        <fieldset className="space-y-3" disabled={busy}>
          <label className="block">Application name<input name="name" className={field} maxLength={128} required /></label>
          <label className="block">Application template
            <select className={field} value={templateId} required onChange={(event) => {
              setTemplateId(event.currentTarget.value);
              setServiceIds({});
            }}>
              <option value="">Select a template</option>
              {templates.map((template) => <option key={template.id} value={template.id}>{template.name}</option>)}
            </select>
          </label>
          {slots.map(({ ref, pkg, prepared }) => (
            <div key={ref} className="space-y-1">
              <label className="block">Prepared actr · {pkg.type}
                <select
                  className={field}
                  value={serviceIds[ref] ?? ""}
                  required
                  disabled={prepared.length === 0}
                  onChange={(event) => {
                    setServiceIds({ ...serviceIds, [ref]: event.currentTarget.value });
                  }}
                >
                  <option value="">{prepared.length ? "Select a prepared actr" : "No matching prepared actr"}</option>
                  {prepared.map((item) => {
                    const pool = servicePool(item);
                    return <option key={item.id} value={item.id} disabled={!selectable(item)}>
                      {item.name} · {pool?.name ?? "Needs resource pool"} · {formatAspResources(item.resources)}{pool && !selectable(item) ? " · Pool unavailable" : ""}
                    </option>;
                  })}
                </select>
              </label>
              {loaded && prepared.length === 0 && (
                <p className="text-xs text-amber-800">
                  No prepared actr matches this package.{" "}
                  <Link
                    to="/admin/services/asp?tab=prepared"
                    onClick={onClose}
                    className="font-medium text-blue-700 hover:underline"
                  >
                    Prepare actr in ASP →
                  </Link>
                </p>
              )}
            </div>
          ))}
          <p className="text-xs text-gray-500">Each actr uses the resource pool and budget selected when it was prepared.</p>
          <label className="block">Join policy
            <select className={field} name="membership" defaultValue="invite-only">
              <option value="invite-only">Invitation required</option>
              <option value="open">Open</option>
            </select>
          </label>
          {connections && connectionDefaults && (
            <AppConnectionFields
              value={connections}
              onChange={setConnections}
              defaults={connectionDefaults}
              relayUrl={relayUrl}
              disabled={busy}
            />
          )}
          {observability && observabilityDefaults && (
            <AppObservabilityFields
              value={observability}
              onChange={setObservability}
              defaults={observabilityDefaults}
              disabled={busy}
            />
          )}
        </fieldset>
        {error && <p role="alert" className="text-red-700">{error}</p>}
        <div className="flex justify-end gap-2">
          <button type="button" className={managementButton.secondary} disabled={busy} onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className={managementButton.primary} disabled={busy || !complete}>
            {busy ? "Creating application…" : "Create application"}
          </button>
        </div>
      </form>
    </ManagementDialog>
  );
}
