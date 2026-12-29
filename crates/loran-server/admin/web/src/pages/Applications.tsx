import { useCallback, useEffect, useRef, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { api, type AdminCapabilities, type AppInfo, type AspManagedService, type AspInventory } from "../lib/api";
import { AppTable } from "../components/apps/AppTable";
import { SignedAppRequest } from "../components/apps/SignedAppRequest";
import { AppForm } from "../components/apps/AppForm";
import { PreparedApplicationForm } from "../components/apps/PreparedApplicationForm";
import { ApplicationPublisherLayout } from "../components/layout/ApplicationPublisherLayout";
import { IdentityReview } from "../components/identity/IdentityReview";
import { managementButton } from "../components/ui/ManagementControls";

export function Applications() {
  const navigate = useNavigate();
  const [apps, setApps] = useState<AppInfo[]>([]);
  const [services, setServices] = useState<AspManagedService[]>([]);
  const [pendingApplications, setPendingApplications] = useState<AspInventory["pending_applications"]>([]);
  const [canceling, setCanceling] = useState(false);
  const [caps, setCaps] = useState<AdminCapabilities | null>(null);
  const [error, setError] = useState("");
  const [showForm, setShowForm] = useState(false);
  const [showPreparedForm, setShowPreparedForm] = useState(false);
  const [aspConfigured, setAspConfigured] = useState(false);
  const [pendingService, setPendingService] = useState("");
  const [inventoryVersion, setInventoryVersion] = useState(0);
  const [pendingQueuedAt, setPendingQueuedAt] = useState(0);
  const creationAttempts = pendingApplications.filter((item) => !item.app_active);
  const refresh = useCallback(async () => {
    const [list, capabilities] = await Promise.all([api.listApps(), api.getCapabilities()]);
    setApps(list.apps);
    setCaps(capabilities);
    setError("");
  }, []);
  useEffect(() => {
    refresh().catch((e) => setError(e.message));
  }, [refresh]);
  const inventoryController = useRef<AbortController | null>(null);
  const inventoryRevision = useRef(0);
  const refreshInventory = useCallback(async (signal?: AbortSignal) => {
    if (!signal) {
      inventoryController.current?.abort();
    }
    const controller = signal ? null : new AbortController();
    if (controller) {
      inventoryController.current = controller;
    }
    const activeSignal = signal ?? controller?.signal;
    const revision = ++inventoryRevision.current;
    const inventory = await api.getAspInventory(activeSignal);
    if (!activeSignal?.aborted && inventoryRevision.current === revision) {
      setAspConfigured(true);
      setServices(inventory.services);
      setPendingApplications(inventory.pending_applications);
      setInventoryVersion((version) => version + 1);
    }
  }, []);
  useEffect(() => {
    const controller = new AbortController();
    const load = () => void refreshInventory(controller.signal).catch(() => undefined);
    load();
    const timer = window.setInterval(load, 10_000);
    return () => {
      controller.abort();
      inventoryController.current?.abort();
      inventoryRevision.current += 1;
      window.clearInterval(timer);
    };
  }, [refreshInventory]);
  useEffect(() => {
    if (!pendingService) return;
    const controller = new AbortController();
    const timer = window.setInterval(() => {
      void refresh().catch((e) => {
        if (!controller.signal.aborted) setError(e.message);
      });
      void refreshInventory(controller.signal).catch(() => undefined);
    }, 3000);
    return () => {
      controller.abort();
      window.clearInterval(timer);
    };
  }, [pendingService, refresh, refreshInventory]);
  useEffect(() => {
    if (!pendingService) return;
    const service = services.find((item) => item.id === pendingService);
    if (service?.state === "failed" || service?.state === "canceled") {
      if (service.state === "failed") {
        setError(service.detail || "Application deployment failed.");
      }
      setPendingService("");
    } else if (service && apps.some((app) => app.app_id === service.app_id)) {
      setPendingService("");
    } else if (
      inventoryVersion > pendingQueuedAt &&
      !service &&
      !pendingApplications.some((item) => !item.canceled && !item.creation_failed)
    ) {
      setPendingService("");
    }
  }, [apps, services, pendingApplications, pendingService, inventoryVersion, pendingQueuedAt]);
  return (
    <ApplicationPublisherLayout
      description="Applications hosted by this node. Each App ID is its full Realm name."
      headerActions={
        <div className="flex flex-wrap gap-2">
          {aspConfigured && (
            <>
              <Link to="/admin/services/asp" className={managementButton.secondary}>Managed actrs</Link>
              <button
                disabled={!caps?.realm_writes_enabled}
                onClick={() => setShowForm(true)}
                className={managementButton.secondary}
              >
                Create self-hosted app
              </button>
              <button
                disabled={!caps?.realm_writes_enabled}
                onClick={() => setShowPreparedForm(true)}
                className={managementButton.primary}
              >
                Create app
              </button>
            </>
          )}
          {!aspConfigured && (
            <button
              disabled={!caps?.realm_writes_enabled}
              onClick={() => setShowForm(true)}
              className={managementButton.primary}
            >
              Create app
            </button>
          )}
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
      {pendingService && <p role="status" className="text-sm">App created. Open the App to see its deployment status.</p>}
      {showPreparedForm && (
        <PreparedApplicationForm
          connectionDefaults={caps?.connection_defaults}
          observabilityDefaults={caps?.observability_defaults}
          relayUrl={caps?.wss_relay_url}
          onClose={() => setShowPreparedForm(false)}
          onFailed={() => void refreshInventory().catch(() => undefined)}
          onQueued={(id) => {
            setShowPreparedForm(false);
            setPendingQueuedAt(inventoryVersion);
            setPendingService(id);
            void refresh().catch((e) => setError(e.message));
            void refreshInventory().catch(() => undefined);
          }}
        />
      )}
      {creationAttempts.length > 0 && (
        <section aria-label="Application creation attempts" className="space-y-2">
          <h2 className="font-semibold">Application creation attempts</h2>
          <ul className="space-y-2 text-sm">
            {creationAttempts.map((attempt) => (
              <li key={attempt.operation_id} className="rounded-lg border p-3">
                <code>{attempt.app_id}</code>
                <p>{attempt.creation_failed
                  ? attempt.canceled ? "Creation failed. Resources released." : "Creation failed. Releasing resources."
                  : attempt.canceled ? "Creation canceled." : "Waiting for App Profile publication."}</p>
                {attempt.detail && <p>{attempt.detail}</p>}
                {!attempt.canceled && !attempt.creation_failed && caps?.realm_writes_enabled && (
                  <button className={managementButton.secondary} disabled={canceling} onClick={() => {
                    setCanceling(true);
                    void api.cancelAspApplicationDeployment(attempt.operation_id)
                      .then(() => refreshInventory())
                      .catch((cause) => setError(cause.message))
                      .finally(() => setCanceling(false));
                  }}>
                    Cancel deployment
                  </button>
                )}
              </li>
            ))}
          </ul>
        </section>
      )}
      {caps && <AppTable apps={apps} services={services} onOpen={(id) => navigate("/admin/apps/" + encodeURIComponent(id))} />}
      <SignedAppRequest
        disabled={!caps?.realm_writes_enabled}
        onAccepted={() => void refresh().catch((e) => setError(e.message))}
      />
      <IdentityReview kind="realm-domains" disabled={!caps?.realm_writes_enabled} />
      {showForm && caps?.realm_writes_enabled && (
        <AppForm
          provider={caps.provider_id}
          connectionDefaults={caps.connection_defaults}
          observabilityDefaults={caps.observability_defaults}
          relayUrl={caps.wss_relay_url}
          limit={caps.max_members_per_realm}
          packageVerifierAvailable={caps.package_verifier_available}
          onSubmit={async (data) => {
            const response = await api.createApp(data);
            void refresh().catch((e) => setError(e.message));
            return response;
          }}
          onClose={() => setShowForm(false)}
          onRefresh={() => {
            void refresh().catch((e) => setError(e.message));
          }}
        />
      )}
    </ApplicationPublisherLayout>
  );
}
