import { Activity, ChevronDown } from "lucide-react";
import type { AppObservabilityDefaults, AppObservabilityOverrides } from "../../lib/api";
import { observabilitySettingsLabel } from "../../locales/zh-Hans";
import { ManagementStatus } from "../ui/ManagementControls";

export interface ObservabilityDraft {
  enabled: boolean;
  endpoint: string;
  logsEnabled: boolean;
}

export function observabilityDraft(defaults: AppObservabilityDefaults): ObservabilityDraft {
  return {
    enabled: defaults.enabled,
    endpoint: defaults.endpoint ?? "",
    logsEnabled: defaults.logs_enabled,
  };
}

export function validateObservabilityDraft(draft: ObservabilityDraft): string | null {
  if (draft.enabled && !draft.endpoint.trim()) {
    return "OpenTelemetry requires an OTLP Collector endpoint when enabled.";
  }
  return null;
}

export function observabilityOverrides(
  draft: ObservabilityDraft,
  defaults: AppObservabilityDefaults,
): AppObservabilityOverrides | undefined {
  if (!draft.enabled) {
    return defaults.enabled ? { enabled: false } : undefined;
  }
  const overrides: AppObservabilityOverrides = {};
  const trimmedEndpoint = draft.endpoint.trim();
  const defaultEndpoint = (defaults.endpoint ?? "").trim();
  if (!defaults.enabled) {
    overrides.enabled = true;
  }
  if (trimmedEndpoint && trimmedEndpoint !== defaultEndpoint) {
    overrides.endpoint = trimmedEndpoint;
  }
  if (draft.logsEnabled !== defaults.logs_enabled) {
    overrides.logs_enabled = draft.logsEnabled;
  }
  return Object.keys(overrides).length ? overrides : undefined;
}

const field = "grid min-w-0 gap-1 text-sm font-medium text-gray-700";
const input = "w-full min-w-0 rounded-lg border border-gray-300 px-3 py-2 font-mono text-sm disabled:opacity-60";
const action = "shrink-0 rounded-md border border-gray-200 px-2 py-1 text-xs font-medium text-blue-700 hover:bg-blue-50 disabled:opacity-50";
const heading = "flex flex-wrap items-baseline justify-between gap-1";

export function AppObservabilityFields({ value, onChange, defaults, disabled }: {
  value: ObservabilityDraft;
  onChange: (value: ObservabilityDraft) => void;
  defaults: AppObservabilityDefaults;
  disabled: boolean;
}) {
  const chinese = navigator.language.toLowerCase().startsWith("zh");
  const overrides = observabilityOverrides(value, defaults);
  const initial = observabilityDraft(defaults);
  const canRestore =
    value.enabled !== initial.enabled ||
    value.endpoint.trim() !== initial.endpoint.trim() ||
    value.logsEnabled !== initial.logsEnabled;

  return (
    <details className="group rounded-lg border border-gray-200">
      <summary className="flex cursor-pointer list-none items-center gap-2 rounded-lg bg-gray-50 p-3 hover:bg-gray-100 group-open:rounded-b-none [&::-webkit-details-marker]:hidden">
        <Activity size={16} aria-hidden="true" className="shrink-0 text-blue-700" />
        <span className="min-w-0 flex-1">
          <span lang={chinese ? "zh-Hans" : undefined} className="block text-sm font-semibold text-gray-900">
            {chinese ? observabilitySettingsLabel : "OpenTelemetry settings"}
          </span>
        </span>
        <ManagementStatus tone={overrides ? "info" : "neutral"}>{overrides ? "Customized" : "Defaults"}</ManagementStatus>
        <ChevronDown size={16} aria-hidden="true" className="shrink-0 text-gray-500 group-open:rotate-180" />
      </summary>

      <fieldset disabled={disabled} aria-label="OpenTelemetry settings" className="min-w-0 space-y-3 border-t border-gray-200 p-3">
        <div className={heading}>
          <p className="text-xs text-gray-500">Signed into the application’s App Profile for both Service and client runtimes.</p>
          <button type="button" className={action} disabled={!canRestore} onClick={() => onChange(initial)}>Restore defaults</button>
        </div>
        <label className="flex items-center gap-2 text-sm font-medium text-gray-700">
          <input
            type="checkbox"
            checked={value.enabled}
            onChange={(event) => onChange({ ...value, enabled: event.target.checked })}
          />
          <span>Enable OpenTelemetry (Traces &amp; Metrics)</span>
        </label>
        <label className={field}>
          <span className={heading}>
            OTLP Collector endpoint
            {overrides?.endpoint && <small className="text-blue-700">Edited</small>}
          </span>
          <input
            aria-label="OTLP Collector endpoint"
            className={input}
            type="url"
            spellCheck={false}
            disabled={!value.enabled}
            placeholder="otlp+https://otel.example.com"
            value={value.endpoint}
            onChange={(event) => onChange({ ...value, endpoint: event.target.value })}
          />
        </label>
        <label className="flex items-center gap-2 text-sm font-medium text-gray-700">
          <input
            type="checkbox"
            disabled={!value.enabled}
            checked={value.enabled && value.logsEnabled}
            onChange={(event) => onChange({ ...value, logsEnabled: event.target.checked })}
          />
          <span>Export logs over OTLP</span>
        </label>
        <p className="text-xs text-gray-500">Use encrypted public OTLP endpoints (`https://`, `otlp+https://`, or `otlp+grpcs://`).</p>
      </fieldset>
    </details>
  );
}
