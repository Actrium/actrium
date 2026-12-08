import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import { useSearchParams } from "react-router-dom";
import {
  Boxes,
  LayoutDashboard,
  PackageCheck,
  RefreshCw,
  Server,
  Store,
} from "lucide-react";
import { api, type AspInventory } from "../../lib/api";
import { operationId } from "../../lib/utils";
import {
  ManagementStatus,
  managementButton,
} from "../../components/ui/ManagementControls";
import { PublishedServices } from "./PublishedServices";
import { AspOverview } from "./AspOverview";
import { AspResourcePools } from "./AspResourcePools";
import { AspPublishers } from "./AspPublishers";
import { AspManagedServices } from "./AspManagedServices";
import type { Dashboard } from "./asp-management-types";
import type { TabId } from "./asp-ui-common";

const tabs = [
  { id: "overview", label: "Overview", icon: LayoutDashboard },
  { id: "pools", label: "Resource pools", icon: Server },
  { id: "publishers", label: "Publishers", icon: Store },
  { id: "prepared", label: "Prepared Services", icon: PackageCheck },
  { id: "managed", label: "Managed Services", icon: Boxes },
] as const;

export function AspManagement({
  aspUrl,
  guide,
}: {
  aspUrl: string;
  guide: ReactNode;
}) {
  const [searchParams, setSearchParams] = useSearchParams();
  const requestedTab = searchParams.get("tab");
  const active: TabId =
    tabs.find((tab) => tab.id === requestedTab)?.id ?? "overview";
  const refs = useRef<Record<string, HTMLButtonElement | null>>({});
  const [dashboard, setDashboard] = useState<Dashboard | null>(null);
  const [inventory, setInventory] = useState<AspInventory | null>(null);
  const [dashboardError, setDashboardError] = useState("");
  const [inventoryError, setInventoryError] = useState("");
  const [actionError, setActionError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const attempts = useRef(new Map<string, string>());
  const refresh = useCallback(async (signal?: AbortSignal) => {
    const [management, managed] = await Promise.allSettled([
      api.aspManagement<Dashboard>("/dashboard", undefined, signal),
      api.getAspInventory(signal),
    ]);
    if (signal?.aborted) return;
    if (management.status === "fulfilled") {
      setDashboard(management.value);
      setDashboardError("");
    } else
      setDashboardError(
        management.reason instanceof Error
          ? management.reason.message
          : "Could not load ASP management.",
      );
    if (managed.status === "fulfilled") {
      setInventory(managed.value);
      setInventoryError("");
    } else
      setInventoryError(
        managed.reason instanceof Error
          ? managed.reason.message
          : "Could not load Service inventory.",
      );
  }, []);
  useEffect(() => {
    const controller = new AbortController();
    void refresh(controller.signal);
    const timer = window.setInterval(
      () => void refresh(controller.signal),
      10_000,
    );
    return () => {
      controller.abort();
      window.clearInterval(timer);
    };
  }, [refresh]);
  async function run(action: () => Promise<unknown>, success: string) {
    if (busy) return;
    setBusy(true);
    setActionError("");
    setNotice("");
    try {
      await action();
      setNotice(success);
      await refresh();
    } catch (cause) {
      setActionError(
        cause instanceof Error ? cause.message : "The operation failed.",
      );
    } finally {
      setBusy(false);
    }
  }
  async function request(path: string, body: Record<string, unknown>) {
    const fingerprint = JSON.stringify([path, body]);
    const id = attempts.current.get(fingerprint) ?? operationId();
    attempts.current.set(fingerprint, id);
    const result = await api.aspManagement(path, { ...body, request_id: id });
    attempts.current.delete(fingerprint);
    return result;
  }
  function clearFeedback() {
    setActionError("");
    setNotice("");
  }
  function selectTab(tab: TabId) {
    const params = new URLSearchParams(searchParams);
    if (tab === "overview") params.delete("tab");
    else params.set("tab", tab);
    setSearchParams(params);
    setActionError("");
    setNotice("");
  }
  function onTabKey(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    let target = index;
    if (event.key === "ArrowRight") target = (index + 1) % tabs.length;
    else if (event.key === "ArrowLeft")
      target = (index - 1 + tabs.length) % tabs.length;
    else if (event.key === "Home") target = 0;
    else if (event.key === "End") target = tabs.length - 1;
    else return;
    event.preventDefault();
    selectTab(tabs[target].id);
    refs.current[tabs[target].id]?.focus();
  }
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-gray-200 bg-white px-4 py-3 text-sm">
        <div className="flex min-w-0 flex-wrap items-center gap-3">
          <ManagementStatus tone="success">Configured</ManagementStatus>
          <span className="text-gray-500">Agent endpoint</span>
          <code className="break-all text-xs text-gray-700">{aspUrl}</code>
        </div>
        <button
          type="button"
          className={managementButton.secondary}
          disabled={busy}
          onClick={() => void refresh()}
        >
          <RefreshCw size={14} /> Refresh
        </button>
      </div>
      <div className="overflow-x-auto border-b border-gray-200">
        <div
          role="tablist"
          aria-label="ASP sections"
          className="flex min-w-max gap-1"
        >
          {tabs.map((tab, index) => {
            const Icon = tab.icon;
            return (
              <button
                key={tab.id}
                ref={(node) => {
                  refs.current[tab.id] = node;
                }}
                id={`asp-tab-${tab.id}`}
                type="button"
                role="tab"
                aria-selected={active === tab.id}
                aria-controls={`asp-panel-${tab.id}`}
                tabIndex={active === tab.id ? 0 : -1}
                onKeyDown={(event) => onTabKey(event, index)}
                onClick={() => selectTab(tab.id)}
                className={`inline-flex items-center gap-2 border-b-2 px-4 py-3 text-sm font-medium transition-colors ${active === tab.id ? "border-blue-600 text-blue-700" : "border-transparent text-gray-500 hover:border-gray-300 hover:text-gray-800"}`}
              >
                <Icon size={16} aria-hidden="true" />
                {tab.label}
              </button>
            );
          })}
        </div>
      </div>
      {(dashboardError || inventoryError) && (
        <div
          role="alert"
          className="space-y-1 rounded-lg border border-red-200 bg-red-50 px-4 py-3 text-sm text-red-700"
        >
          {dashboardError && <p>ASP management: {dashboardError}</p>}
          {inventoryError && <p>Service inventory: {inventoryError}</p>}
          <p>Previously loaded information may be out of date.</p>
        </div>
      )}
      {actionError && (
        <p
          role="alert"
          className="rounded-lg border border-red-200 bg-red-50 px-4 py-3 text-sm text-red-700"
        >
          {actionError}
        </p>
      )}
      {notice && (
        <p
          role="status"
          className="rounded-lg bg-green-50 px-4 py-3 text-sm text-green-800"
        >
          {notice}
        </p>
      )}
      <section
        role="tabpanel"
        id={`asp-panel-${active}`}
        aria-labelledby={`asp-tab-${active}`}
        tabIndex={0}
      >
        {active === "overview" && (
          <AspOverview
            dashboard={dashboard}
            inventory={inventory}
            guide={guide}
            selectTab={selectTab}
          />
        )}
        {active === "pools" && (
          <AspResourcePools
            dashboard={dashboard}
            busy={busy}
            run={run}
            guide={guide}
            error={actionError}
            notice={notice}
            clearFeedback={clearFeedback}
          />
        )}
        {active === "publishers" && (
          <AspPublishers
            dashboard={dashboard}
            busy={busy}
            run={run}
            error={actionError}
            notice={notice}
            clearFeedback={clearFeedback}
          />
        )}
        {active === "prepared" && (
          <PublishedServices
            inventory={inventory}
            dashboard={dashboard}
            onRefresh={() => refresh()}
          />
        )}
        {active === "managed" && (
          <AspManagedServices
            dashboard={dashboard}
            inventory={inventory}
            busy={busy}
            run={run}
            request={request}
            error={actionError}
            notice={notice}
            clearFeedback={clearFeedback}
          />
        )}
      </section>
    </>
  );
}
