import { useEffect, useRef, useState, type FormEvent } from "react";
import { Link } from "react-router-dom";
import { api, type ApplicationTemplate, type AspApplicationRequest, type AspInventory } from "../../lib/api";
import { formatAspResources } from "../../lib/asp-resources";
import { operationId } from "../../lib/utils";
import { ManagementDialog } from "../ui/ManagementDialog";
import { managementButton } from "../ui/ManagementControls";

const field = "w-full rounded-lg border border-gray-300 bg-white px-3 py-2";

export function PreparedApplicationForm({ onClose, onQueued, onFailed }: {
  onClose: () => void;
  onQueued: (serviceId: string) => void;
  onFailed: () => void;
}) {
  const [templates, setTemplates] = useState<ApplicationTemplate[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [inventory, setInventory] = useState<AspInventory>();
  const [templateId, setTemplateId] = useState("");
  const [poolId, setPoolId] = useState("");
  const [serviceIds, setServiceIds] = useState<Record<string, string>>({});
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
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
  const complete = slots.length > 0 && chosen.every(Boolean);
  const pools = complete ? inventory?.pools.filter((pool) =>
    chosen.every((service) => service && pool.profiles.includes(service.profile))) ?? [] : [];
  const multiService = slots.length > 1;
  const required = chosen.reduce((total, service) => ({
    cpu_millis: total.cpu_millis + (service?.resources.cpu_millis ?? 0),
    memory_bytes: total.memory_bytes + (service?.resources.memory_bytes ?? 0),
    storage_bytes: total.storage_bytes + (service?.resources.storage_bytes ?? 0),
  }), { cpu_millis: 0, memory_bytes: 0, storage_bytes: 0 });
  const available = pools.find((pool) => pool.id === poolId)?.available;
  const shortfall = available && {
    cpu_millis: Math.max(0, required.cpu_millis - available.cpu_millis),
    memory_bytes: Math.max(0, required.memory_bytes - available.memory_bytes),
    storage_bytes: Math.max(0, required.storage_bytes - available.storage_bytes),
  };
  const hasShortfall = shortfall && Object.values(shortfall).some((quantity) => quantity > 0);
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
    if (busy || !selection || !complete || !poolId) return;
    const fields = new FormData(event.currentTarget);
    const options: Omit<AspApplicationRequest, "request_id"> = {
      name: String(fields.get("name")).trim(),
      template_id: templateId,
      service_id: serviceIds[selection.primary_package],
      dependency_services: Object.fromEntries(slots.filter(({ ref }) => ref !== selection.primary_package)
        .map(({ ref }) => [ref, serviceIds[ref]])),
      pool_id: poolId,
      open: multiService || fields.get("membership") === "open",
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
            <p>No prepared Services are available in ASP yet.</p>
            <Link
              to="/admin/services/asp?tab=prepared"
              onClick={onClose}
              className="mt-1 inline-block font-medium text-blue-700 hover:underline"
            >
              Prepare Service in ASP →
            </Link>
          </div>
        )}
        <fieldset className="space-y-3" disabled={busy}>
          <label className="block">Application name<input name="name" className={field} maxLength={128} required /></label>
          <label className="block">Application template
            <select className={field} value={templateId} required onChange={(event) => {
              setTemplateId(event.currentTarget.value);
              setServiceIds({});
              setPoolId("");
            }}>
              <option value="">Select a template</option>
              {templates.map((template) => <option key={template.id} value={template.id}>{template.name}</option>)}
            </select>
          </label>
          {slots.map(({ ref, pkg, prepared }) => (
            <div key={ref} className="space-y-1">
              <label className="block">Prepared Service · {pkg.type}
                <select
                  className={field}
                  value={serviceIds[ref] ?? ""}
                  required
                  disabled={prepared.length === 0}
                  onChange={(event) => {
                    setServiceIds({ ...serviceIds, [ref]: event.currentTarget.value });
                    setPoolId("");
                  }}
                >
                  <option value="">{prepared.length ? "Select a prepared Service" : "No matching prepared Service"}</option>
                  {prepared.map((item) => <option key={item.id} value={item.id}>{item.name} · {formatAspResources(item.resources)}</option>)}
                </select>
              </label>
              {loaded && prepared.length === 0 && (
                <p className="text-xs text-amber-800">
                  No prepared Service matches this package.{" "}
                  <Link
                    to="/admin/services/asp?tab=prepared"
                    onClick={onClose}
                    className="font-medium text-blue-700 hover:underline"
                  >
                    Prepare Service in ASP →
                  </Link>
                </p>
              )}
            </div>
          ))}
          {complete && <p>Required · {formatAspResources(required)}</p>}
          <div className="space-y-1">
            <label className="block">Resource pool
              <select
                className={field}
                name="pool"
                value={poolId}
                disabled={!complete || pools.length === 0}
                onChange={(event) => setPoolId(event.currentTarget.value)}
                required
              >
                <option value="">
                  {!complete
                    ? "Select prepared Services first"
                    : pools.length
                      ? "Select an online pool"
                      : "No matching online pool"}
                </option>
                {pools.map((pool) => <option key={pool.id} value={pool.id}>{pool.name}</option>)}
              </select>
            </label>
            {complete && pools.length === 0 && (
              <p className="text-xs text-amber-800">
                No online resource pool supports the selected Service profile.{" "}
                <Link
                  to="/admin/services/asp?tab=pools"
                  onClick={onClose}
                  className="font-medium text-blue-700 hover:underline"
                >
                  Manage resource pools in ASP →
                </Link>
              </p>
            )}
          </div>
          {available && <p>Available · {formatAspResources(available)}</p>}
          {hasShortfall && <p role="status">Budget shortfall · {formatAspResources(shortfall)}</p>}
          <label className="block">Realm membership
            <select className={field} name="membership" key={String(multiService)} defaultValue={multiService ? "open" : "invite-only"}>
              {!multiService && <option value="invite-only">Invitation required</option>}
              <option value="open">Open</option>
            </select>
          </label>
        </fieldset>
        {error && <p role="alert" className="text-red-700">{error}</p>}
        <div className="flex justify-end gap-2">
          <button type="button" className={managementButton.secondary} disabled={busy} onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className={managementButton.primary} disabled={busy || !complete || !pools.length || !poolId}>
            {busy ? "Creating application…" : "Create application"}
          </button>
        </div>
      </form>
    </ManagementDialog>
  );
}
