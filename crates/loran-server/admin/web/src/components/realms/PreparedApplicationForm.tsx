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
  const [serviceId, setServiceId] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const attempt = useRef<{ payload: string; id: string } | undefined>(undefined);
  const selected = templates.find((template) => template.id === templateId);
  const primary = selected?.selection.packages[selected.selection.primary_package];
  const prepared = inventory?.prepared_services.filter((service) =>
    service.service_digest === primary?.sha256 && service.service_type === primary?.type) ?? [];
  const service = prepared.find((item) => item.id === serviceId);
  const pools = inventory?.pools.filter((pool) => service && pool.profiles.includes(service.profile)) ?? [];
  const unsupported = selected && Object.keys(selected.selection.packages).length !== 2;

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
    if (busy || !service || unsupported) return;
    const fields = new FormData(event.currentTarget);
    const options: Omit<AspApplicationRequest, "request_id"> = {
      name: String(fields.get("name")).trim(),
      template_id: templateId,
      service_id: service.id,
      pool_id: String(fields.get("pool")),
      open: fields.get("membership") === "open",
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
              setServiceId("");
            }}>
              <option value="">Select a template</option>
              {templates.map((template) => <option key={template.id} value={template.id}>{template.name}</option>)}
            </select>
          </label>
          {unsupported && <p className="text-gray-600">This template requires additional managed Services with a trusted Host policy.</p>}
          <label className="block">Prepared Service
            <select className={field} value={serviceId} required onChange={(event) => setServiceId(event.currentTarget.value)}>
              <option value="">{selected && !prepared.length ? "No matching prepared Service" : "Select a prepared Service"}</option>
              {prepared.map((item) => <option key={item.id} value={item.id}>{item.name} · {item.service_type}</option>)}
            </select>
          </label>
          <label className="block">Resource pool
            <select className={field} name="pool" key={serviceId} defaultValue="" required>
              <option value="">Select an online pool</option>
              {pools.map((pool) => <option key={pool.id} value={pool.id}>{pool.name}</option>)}
            </select>
          </label>
          <label className="block">Realm membership
            <select className={field} name="membership" defaultValue="invite-only">
              <option value="invite-only">Invitation required</option>
              <option value="open">Open</option>
            </select>
          </label>
        </fieldset>
        {error && <p role="alert" className="text-red-700">{error}</p>}
        <button type="submit" className={managementButton.primary} disabled={busy || !service || !pools.length || !!unsupported}>
          {busy ? "Creating application…" : "Create application"}
        </button>
      </form>
    </ManagementDialog>
  );
}
