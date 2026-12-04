import { useEffect, useRef, useState, type FormEvent } from "react";
import { api, type ApplicationTemplate, type AspApplicationRequest, type AspInventory } from "../../lib/api";
import { ManagementDialog } from "../ui/ManagementDialog";
import { managementButton } from "../ui/ManagementControls";

const field = "w-full rounded-lg border border-gray-300 bg-white px-3 py-2";

export function PreparedApplicationForm({ onClose, onQueued }: {
  onClose: () => void;
  onQueued: (serviceId: string) => void;
}) {
  const [templates, setTemplates] = useState<ApplicationTemplate[]>([]);
  const [inventory, setInventory] = useState<AspInventory>();
  const [templateId, setTemplateId] = useState("");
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

  useEffect(() => {
    const controller = new AbortController();
    void Promise.all([api.listApplicationTemplates(), api.getAspInventory(controller.signal)]).then(
      ([results, current]) => {
        if (controller.signal.aborted) return;
        setTemplates(results);
        setInventory(current);
      },
      (cause) => {
        if (!controller.signal.aborted) setError(cause.message);
      },
    );
    return () => controller.abort();
  }, []);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy || !selection || !complete) return;
    const fields = new FormData(event.currentTarget);
    const options: Omit<AspApplicationRequest, "request_id"> = {
      name: String(fields.get("name")).trim(),
      template_id: templateId,
      service_id: serviceIds[selection.primary_package],
      dependency_services: Object.fromEntries(slots.filter(({ ref }) => ref !== selection.primary_package)
        .map(({ ref }) => [ref, serviceIds[ref]])),
      pool_id: String(fields.get("pool")),
      open: multiService || fields.get("membership") === "open",
    };
    const payload = JSON.stringify(options);
    const id = attempt.current?.payload === payload ? attempt.current.id : crypto.randomUUID();
    attempt.current = { payload, id };
    setBusy(true);
    setError("");
    try {
      const receipt = await api.createAspApplication({ ...options, request_id: id });
      onQueued(receipt.service_id);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Application creation failed.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <ManagementDialog title="Create app with a prepared Service" busy={busy} onClose={onClose}>
      <form className="space-y-3 text-sm" onSubmit={(event) => void submit(event)}>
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
            <label key={ref} className="block">Prepared Service · {pkg.type}
              <select className={field} value={serviceIds[ref] ?? ""} required onChange={(event) =>
                setServiceIds({ ...serviceIds, [ref]: event.currentTarget.value })}>
                <option value="">{prepared.length ? "Select a prepared Service" : "No matching prepared Service"}</option>
                {prepared.map((item) => <option key={item.id} value={item.id}>{item.name}</option>)}
              </select>
            </label>
          ))}
          <label className="block">Resource pool
            <select className={field} name="pool" key={Object.values(serviceIds).join(",")} defaultValue="" required>
              <option value="">Select an online pool</option>
              {pools.map((pool) => <option key={pool.id} value={pool.id}>{pool.name}</option>)}
            </select>
          </label>
          <label className="block">Realm membership
            <select className={field} name="membership" key={String(multiService)} defaultValue={multiService ? "open" : "invite-only"}>
              {!multiService && <option value="invite-only">Invitation required</option>}
              <option value="open">Open</option>
            </select>
          </label>
        </fieldset>
        {error && <p role="alert" className="text-red-700">{error}</p>}
        <button type="submit" className={managementButton.primary} disabled={busy || !complete || !pools.length}>
          {busy ? "Creating application…" : "Create application"}
        </button>
      </form>
    </ManagementDialog>
  );
}
