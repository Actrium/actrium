import { ChevronDown, SlidersHorizontal } from "lucide-react";
import type { AppConnectionOverrides, AppConnectionSettings } from "../../lib/api";
import { connectionSettingsLabel } from "../../locales/zh-Hans";
import { ManagementStatus } from "../ui/ManagementControls";

interface ConnectionDraft {
  signalingUrls: string;
  stunUrls: string;
  turnUrls: string;
}

export function connectionDraft(defaults: AppConnectionSettings): ConnectionDraft {
  return {
    signalingUrls: defaults.signaling_urls.join("\n"),
    stunUrls: defaults.stun_urls.join("\n"),
    turnUrls: defaults.turn_urls.join("\n"),
  };
}

function lines(value: string) {
  return value.split(/\r?\n/).map((url) => url.trim()).filter(Boolean);
}

export function connectionOverrides(draft: ConnectionDraft, defaults: AppConnectionSettings): AppConnectionOverrides | undefined {
  const signaling = lines(draft.signalingUrls);
  const stun = lines(draft.stunUrls);
  const turn = lines(draft.turnUrls);
  const overrides: AppConnectionOverrides = {};
  if (signaling.length > 0 && signaling.join("\n") !== defaults.signaling_urls.join("\n")) {
    overrides.signaling_urls = signaling;
  }
  if (stun.join("\n") !== defaults.stun_urls.join("\n")) overrides.stun_urls = stun;
  if (turn.join("\n") !== defaults.turn_urls.join("\n")) overrides.turn_urls = turn;
  return Object.keys(overrides).length ? overrides : undefined;
}

const field = "grid min-w-0 gap-1 text-sm font-medium text-gray-700";
const input = "w-full min-w-0 rounded-lg border border-gray-300 px-3 py-2 font-mono text-sm disabled:opacity-60";
const action = "shrink-0 rounded-md border border-gray-200 px-2 py-1 text-xs font-medium text-blue-700 hover:bg-blue-50 disabled:opacity-50";
const heading = "flex flex-wrap items-baseline justify-between gap-1";
const fields = [
  ["Signaling", "signalingUrls", "signaling_urls"],
  ["STUN", "stunUrls", "stun_urls"],
  ["TURN", "turnUrls", "turn_urls"],
] as const;

export function AppConnectionFields({ value, onChange, defaults, relayUrl, disabled }: {
  value: ConnectionDraft;
  onChange: (value: ConnectionDraft) => void;
  defaults: AppConnectionSettings;
  relayUrl?: string | null;
  disabled: boolean;
}) {
  const chinese = navigator.language.toLowerCase().startsWith("zh");
  const overrides = connectionOverrides(value, defaults);
  const initial = connectionDraft(defaults);
  const canRestore = fields.some(([, key]) => lines(value[key]).join("\n") !== initial[key]);

  return (
    <details className="group rounded-lg border border-gray-200">
      <summary className="flex cursor-pointer list-none items-center gap-2 rounded-lg bg-gray-50 p-3 hover:bg-gray-100 group-open:rounded-b-none [&::-webkit-details-marker]:hidden">
        <SlidersHorizontal size={16} aria-hidden="true" className="shrink-0 text-blue-700" />
        <span className="min-w-0 flex-1">
          <span lang={chinese ? "zh-Hans" : undefined} className="block text-sm font-semibold text-gray-900">
            {chinese ? connectionSettingsLabel : "Connection settings"}
          </span>
        </span>
        <ManagementStatus tone={overrides ? "info" : "neutral"}>{overrides ? "Customized" : "Defaults"}</ManagementStatus>
        <ChevronDown size={16} aria-hidden="true" className="shrink-0 text-gray-500 group-open:rotate-180" />
      </summary>

      <fieldset disabled={disabled} aria-label="Connection settings" className="min-w-0 space-y-3 border-t border-gray-200 p-3">
        <div className={heading}>
          <p className="text-xs text-gray-500">Changed addresses are saved in the application’s App Profile.</p>
          <button type="button" className={action} disabled={!canRestore} onClick={() => onChange(initial)}>Restore defaults</button>
        </div>
        <label className={field}>
          <span className={heading}>Issuer <small className="text-gray-500">Provided by AFP</small></span>
          <input aria-label="Issuer" className={input + " bg-gray-50"} readOnly value={defaults.issuer_url} />
        </label>
        {fields.map(([label, key, overrideKey]) => (
          <label key={key} className={field}>
            <span className={heading}>
              {label}
              {overrides?.[overrideKey] && (
                <small className="text-blue-700">{overrides[overrideKey].length ? "Edited" : "Disabled"}</small>
              )}
            </span>
            <textarea aria-label={label} className={input} rows={2} spellCheck={false} value={value[key]}
              onChange={(event) => onChange({ ...value, [key]: event.target.value })} />
          </label>
        ))}
        <label className={field}>
          <span className={heading}>WSS Relay <small className="text-gray-500">Provider-managed · Read-only</small></span>
          <input aria-label="WSS Relay" className={input + " bg-gray-50"} readOnly value={relayUrl ?? ""} placeholder="Not advertised" />
        </label>
        <p className="text-xs text-gray-500">Use one address per line. Empty Signaling uses platform defaults. Empty STUN or TURN disables that entry.</p>
      </fieldset>
    </details>
  );
}
