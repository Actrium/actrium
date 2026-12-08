import { useEffect, useRef, useState, type FormEvent } from "react";
import { Link } from "react-router-dom";
import { api, type AspInventory, type PublishedPackage } from "../../lib/api";
import { aspServiceStatus } from "../../lib/asp-services";
import { formatAspResources } from "../../lib/asp-resources";
import { operationId } from "../../lib/utils";
import { managementButton, managementCard, managementCell, managementRow, ManagementTable } from "../../components/ui/ManagementControls";

const field = "w-full rounded-lg border border-gray-300 bg-white px-3 py-2 text-sm";

function releaseOptions(releases: PublishedPackage[]) {
  return releases.map((release) => (
    <option key={release.sha256} value={release.sha256}>
      {release.actr_type} · {release.sha256.slice(0, 12)}
    </option>
  ));
}

export function PublishedServices() {
  const [inventory, setInventory] = useState<AspInventory | null>(null);
  const [releases, setReleases] = useState<PublishedPackage[]>([]);
  const [inventoryError, setInventoryError] = useState("");
  const [releaseError, setReleaseError] = useState("");
  const [deploymentError, setDeploymentError] = useState("");
  const [serviceDigest, setServiceDigest] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [submitted, setSubmitted] = useState("");
  const [refresh, setRefresh] = useState(0);
  const attempt = useRef<{ fingerprint: string; id: string } | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    const loadInventory = () => void api.getAspInventory(controller.signal).then(
      (data) => {
        if (controller.signal.aborted) return;
        setInventory(data);
        setInventoryError("");
      },
      (error) => {
        if (controller.signal.aborted) return;
        setInventory(null);
        setInventoryError(error.message);
      },
    );
    loadInventory();
    const timer = window.setInterval(loadInventory, 10_000);
    return () => {
      controller.abort();
      window.clearInterval(timer);
    };
  }, [refresh]);

  useEffect(() => {
    const controller = new AbortController();
    void api.listAspReleases(controller.signal).then(
      (packages) => {
        if (controller.signal.aborted) return;
        setReleases(packages);
        setReleaseError("");
      },
      (error) => {
        if (controller.signal.aborted) return;
        setReleases([]);
        setReleaseError(error.message);
      },
    );
    return () => controller.abort();
  }, [refresh]);

  const services = releases.filter(({ runtime }) => ["actr.component/1", "actr.container/1", "actr.native/1"].includes(runtime));
  async function prepare(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (submitting) return;
    const values = new FormData(event.currentTarget);
    const options = {
      name: String(values.get("name")).trim(),
      service_digest: serviceDigest,
    };
    const fingerprint = JSON.stringify(options);
    const requestId = attempt.current?.fingerprint === fingerprint ? attempt.current.id : operationId();
    attempt.current = { fingerprint, id: requestId };
    setSubmitting(true);
    setDeploymentError("");
    setSubmitted("");
    try {
      const receipt = await api.prepareAspService({ ...options, request_id: requestId });
      setSubmitted(receipt.name);
      attempt.current = null;
      setRefresh((value) => value + 1);
    } catch (error) {
      setDeploymentError(error instanceof Error ? error.message : "Service preparation failed.");
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <>
      <section className={managementCard + " space-y-4 p-5"}>
        <div className="flex items-center justify-between gap-3">
          <h2 className="font-semibold">Prepare Service from actr publisher</h2>
          <button type="button" className={managementButton.secondary} onClick={() => setRefresh((value) => value + 1)}>
            Refresh releases
          </button>
        </div>
        {inventoryError && <p role="alert" className="text-sm text-red-700">{inventoryError}</p>}
        {releaseError && <p role="alert" className="text-sm text-red-700">{releaseError}</p>}
        <form className="space-y-3 text-sm" onSubmit={(event) => void prepare(event)}>
          <fieldset className="grid gap-3 sm:grid-cols-2" disabled={submitting}>
            <label>Service name<input className={field} name="name" maxLength={128} required /></label>
            <label>Published Service
              <select className={field} value={serviceDigest} onChange={(event) => setServiceDigest(event.currentTarget.value)} required>
                <option value="">Select a published Service</option>
                {releaseOptions(services)}
              </select>
            </label>
          </fieldset>
          <button type="submit" className={managementButton.primary} disabled={submitting || !serviceDigest || !inventory}>
            {submitting ? "Verifying signed package…" : "Prepare Service"}
          </button>
          {deploymentError && <p role="alert" className="text-red-700">{deploymentError}</p>}
          {submitted && <p role="status"><strong>{submitted}</strong> is prepared and available in Applications.</p>}
        </form>
      </section>
      {inventory?.prepared_services?.length ? (
        <section className={managementCard + " overflow-hidden"}>
          <h2 className="px-4 py-3 font-semibold">Prepared Services</h2>
          <ManagementTable label="Prepared Services" columns={["Service", "Release", "Profile", "Resource requirements"]}>
            {inventory.prepared_services.map((service) => (
              <tr key={service.id} className={managementRow}>
                <td className={managementCell}>{service.name}</td>
                <td className={managementCell}><code>{service.service_type}</code></td>
                <td className={managementCell}>{service.profile}</td>
                <td className={managementCell}>{formatAspResources(service.resources)}</td>
              </tr>
            ))}
          </ManagementTable>
        </section>
      ) : null}
      {inventory && (
        <section className={managementCard + " overflow-hidden"}>
          <h2 className="px-4 py-3 font-semibold">Managed Services</h2>
          {inventory.services.length === 0 ? <p className="px-4 pb-4 text-sm text-gray-500">No managed Services.</p> : (
            <ManagementTable label="Managed Services" columns={["Service", "Status", "Application"]}>
              {inventory.services.map((service) => (
                <tr key={service.id} className={managementRow}>
                  <td className={managementCell}><div>{service.name}</div><code className="text-xs">{service.service_type}</code></td>
                  <td className={managementCell}>
                    <div>{aspServiceStatus(service)}</div>
                    {service.health_reason && <p className="text-xs text-gray-600">{service.health_reason}</p>}
                    {service.detail && <p className="text-xs text-gray-600">{service.detail}</p>}
                  </td>
                  <td className={managementCell}>{service.profile_sequence !== null ? (
                    <Link className="text-blue-700 hover:underline" to={"/admin/apps/" + encodeURIComponent(service.realm)}>{service.realm}</Link>
                  ) : <span className="text-gray-500">Waiting for Realm</span>}</td>
                </tr>
              ))}
            </ManagementTable>
          )}
        </section>
      )}
    </>
  );
}
