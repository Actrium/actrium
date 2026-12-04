import { useCallback, useEffect, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { api, type AdminCapabilities, type AspManagedService, type RealmInfo } from "../lib/api";
import { RealmTable } from "../components/realms/RealmTable";
import { SignedAppRequest } from "../components/realms/SignedAppRequest";
import { RealmForm } from "../components/realms/RealmForm";
import { PreparedApplicationForm } from "../components/realms/PreparedApplicationForm";
import { ServicePageLayout } from "../components/layout/ServicePageLayout";
import { IdentityReview } from "../components/identity/IdentityReview";
import { managementButton } from "../components/ui/ManagementControls";

export function Realms() {
  const navigate = useNavigate();
  const [apps, setApps] = useState<RealmInfo[]>([]);
  const [services, setServices] = useState<AspManagedService[]>([]);
  const [caps, setCaps] = useState<AdminCapabilities | null>(null);
  const [error, setError] = useState("");
  const [showForm, setShowForm] = useState(false);
  const [showPreparedForm, setShowPreparedForm] = useState(false);
  const [pendingService, setPendingService] = useState("");
  const refresh = useCallback(async () => {
    const [list, capabilities] = await Promise.all([api.listRealms(), api.getCapabilities()]);
    setApps(list.realms);
    setCaps(capabilities);
    setError("");
  }, []);
  useEffect(() => {
    refresh().catch((e) => setError(e.message));
  }, [refresh]);
  useEffect(() => {
    const controller = new AbortController();
    void api.getAspInventory(controller.signal).then(
      (inventory) => {
        if (!controller.signal.aborted) setServices(inventory.services);
      },
      () => {},
    );
    return () => controller.abort();
  }, [apps]);
  useEffect(() => {
    if (!pendingService) return;
    const timer = window.setInterval(() => {
      void refresh().catch((e) => setError(e.message));
    }, 3000);
    return () => window.clearInterval(timer);
  }, [pendingService, refresh]);
  useEffect(() => {
    const service = services.find((item) => item.id === pendingService);
    if (service?.state === "failed") {
      setError(service.detail || "Application deployment failed.");
      setPendingService("");
    } else if (service && apps.some((app) => app.realm === service.realm)) {
      setPendingService("");
    }
  }, [apps, services, pendingService]);
  return (
    <ServicePageLayout
      title="Applications"
      description="Applications hosted by this node. Each App ID is its full Realm name."
      headerActions={
        <div className="flex flex-wrap gap-2">
          <Link to="/admin/services/asp" className={managementButton.secondary}>Managed Services</Link>
          <button disabled={!caps?.realm_writes_enabled} onClick={() => setShowPreparedForm(true)} className={managementButton.secondary}>
            Create with prepared Service
          </button>
          <button
          disabled={!caps?.realm_writes_enabled}
          onClick={() => setShowForm(true)}
          className={managementButton.primary}
        >
          Create app
          </button>
        </div>
      }
    >
      {error && (
        <p role="alert" className="text-red-700">
          {error}
        </p>
      )}
      {caps?.superv_managed && (
        <p className="text-sm text-gray-600">superv manages application changes on this node.</p>
      )}
      {pendingService && <p role="status" className="text-sm">App created. Deployment queued.</p>}
      {showPreparedForm && (
        <PreparedApplicationForm
          onClose={() => setShowPreparedForm(false)}
          onQueued={(id) => {
            setShowPreparedForm(false);
            setPendingService(id);
            void refresh().catch((e) => setError(e.message));
          }}
        />
      )}
      {caps && <RealmTable realms={apps} services={services} onOpen={(id) => navigate("/admin/apps/" + encodeURIComponent(id))} />}
      <SignedAppRequest
        disabled={!caps?.realm_writes_enabled}
        onAccepted={() => void refresh().catch((e) => setError(e.message))}
      />
      <IdentityReview kind="realm-domains" disabled={!caps?.realm_writes_enabled} />
      {showForm && caps?.realm_writes_enabled && (
        <RealmForm
          provider={caps.provider_id}
          limit={caps.max_members_per_realm}
          packageVerifierAvailable={caps.package_verifier_available}
          onSubmit={async (data) => {
            const response = await api.createRealm(data);
            void refresh().catch((e) => setError(e.message));
            return response;
          }}
          onClose={() => setShowForm(false)}
          onRefresh={() => {
            void refresh().catch((e) => setError(e.message));
          }}
        />
      )}
    </ServicePageLayout>
  );
}
