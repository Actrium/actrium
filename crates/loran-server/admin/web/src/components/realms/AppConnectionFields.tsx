import { ChevronDown, SlidersHorizontal } from "lucide-react";
import type { AppConnectionOverrides, AppConnectionSettings } from "../../lib/api";
import { advancedSettingsLabel as chineseAdvancedSettingsLabel } from "../../locales/zh-Hans";
import { ManagementStatus } from "../ui/ManagementControls";

interface ConnectionDraft {
  issuerUrl: string;
  signalingUrls: string[];
  stunUrls: string;
  turn: { urls: string; audience: string }[];
}

export function connectionDraft(defaults: AppConnectionSettings): ConnectionDraft {
  return {
    issuerUrl: defaults.issuer_url,
    signalingUrls: defaults.signaling_urls,
    stunUrls: defaults.stun_urls.join("\n"),
    turn: defaults.turn.map(({ urls, credential_audience }) => ({
      urls: urls.join("\n"),
      audience: credential_audience ?? "",
    })),
  };
}

function nonEmptyUrls(urls: string[]) {
  return urls.map((url) => url.trim()).filter(Boolean);
}

export function connectionOverrides(draft: ConnectionDraft, defaults: AppConnectionSettings): AppConnectionOverrides | undefined {
  const issuer = draft.issuerUrl.trim();
  const signaling = nonEmptyUrls(draft.signalingUrls);
  const stun = nonEmptyUrls(draft.stunUrls.split("\n"));
  const turn = draft.turn.map(({ urls, audience }) => ({
    urls: nonEmptyUrls(urls.split("\n")),
    ...(audience.trim() ? { credential_audience: audience.trim() } : {}),
  }));
  const overrides: AppConnectionOverrides = {};
  if (issuer !== defaults.issuer_url) overrides.issuer_url = issuer;
  if (JSON.stringify(signaling) !== JSON.stringify(defaults.signaling_urls)) overrides.signaling_urls = signaling;
  if (JSON.stringify(stun) !== JSON.stringify(defaults.stun_urls)) overrides.stun_urls = stun;
  const sameTurnGroups = turn.length === defaults.turn.length && turn.every((group, index) => {
    const inherited = defaults.turn[index];
    return group.credential_audience === inherited.credential_audience &&
      JSON.stringify(group.urls) === JSON.stringify(inherited.urls);
  });
  if (!sameTurnGroups) overrides.turn = turn;
  return Object.keys(overrides).length ? overrides : undefined;
}

const field = "grid min-w-0 gap-1 text-sm font-medium text-gray-700";
const input = "w-full min-w-0 rounded-lg border border-gray-300 px-3 py-2 font-mono text-sm disabled:opacity-60";
const action = "shrink-0 rounded-md border border-gray-200 px-2 py-1 text-xs font-medium text-blue-700 hover:bg-blue-50 disabled:opacity-50";

export function AppConnectionFields({ value, onChange, relayUrl, customized, disabled }: {
  value: ConnectionDraft;
  onChange: (value: ConnectionDraft) => void;
  relayUrl?: string | null;
  customized: boolean;
  disabled: boolean;
}) {
  const chinese = navigator.language.toLowerCase().startsWith("zh");

  function updateTurn(index: number, patch: Partial<ConnectionDraft["turn"][number]>) {
    onChange({ ...value, turn: value.turn.map((group, position) => position === index ? { ...group, ...patch } : group) });
  }

  return (
    <details className="group rounded-lg border border-gray-200">
      <summary className="flex cursor-pointer list-none items-center gap-2 rounded-lg bg-gray-50 p-3 hover:bg-gray-100 group-open:rounded-b-none [&::-webkit-details-marker]:hidden">
        <SlidersHorizontal size={16} aria-hidden="true" className="shrink-0 text-blue-700" />
        <span className="min-w-0 flex-1">
          <span lang={chinese ? "zh-Hans" : undefined} className="block text-sm font-semibold text-gray-900">
            {chinese ? chineseAdvancedSettingsLabel : "Advanced settings"}
          </span>
          <span className="block text-xs text-gray-500">Issuer · Signaling · STUN · TURN · WSS Relay</span>
        </span>
        <ManagementStatus tone={customized ? "info" : "neutral"}>{customized ? "Customized" : "Defaults"}</ManagementStatus>
        <ChevronDown size={16} aria-hidden="true" className="shrink-0 text-gray-500 group-open:rotate-180" />
      </summary>

      <fieldset disabled={disabled} aria-label="Connection settings" className="min-w-0 space-y-3 border-t border-gray-200 p-3">
        <label className={field}>
          Issuer URL
          <input className={input} type="text" inputMode="url" spellCheck={false} autoComplete="off" value={value.issuerUrl}
            onChange={(event) => onChange({ ...value, issuerUrl: event.target.value })} />
        </label>

        <section className="space-y-2 border-t border-gray-100 pt-3" aria-label="Signaling">
          <div className="flex items-center justify-between gap-2">
            <h3 className="text-sm font-semibold text-gray-900">Signaling</h3>
            <button type="button" className={action} onClick={() => onChange({ ...value, signalingUrls: [...value.signalingUrls, ""] })}>
              Add signaling endpoint
            </button>
          </div>
          {value.signalingUrls.map((url, index) => (
            <div key={index} className="flex items-end gap-2">
              <label className={field + " flex-1"}>
                {index === 0 ? "Signaling URL" : "Signaling URL " + (index + 1)}
                <input className={input} type="text" inputMode="url" spellCheck={false} autoComplete="off" value={url}
                  onChange={(event) => onChange({
                    ...value,
                    signalingUrls: value.signalingUrls.map((oldUrl, position) => position === index ? event.target.value : oldUrl),
                  })} />
              </label>
              <button type="button" className={action + " mb-1"} aria-label={"Remove signaling endpoint " + (index + 1)}
                onClick={() => onChange({ ...value, signalingUrls: value.signalingUrls.filter((_, position) => position !== index) })}>
                Remove
              </button>
            </div>
          ))}
          {value.signalingUrls.length > 1 && <p className="text-xs text-gray-500">The first address has the highest priority.</p>}
        </section>

        <section className="space-y-2 border-t border-gray-100 pt-3" aria-label="ICE">
          <div className="flex items-center justify-between gap-2">
            <h3 className="text-sm font-semibold text-gray-900">ICE</h3>
            <button type="button" className={action}
              onClick={() => onChange({ ...value, turn: [...value.turn, { urls: "", audience: "actr.turn" }] })}>
              Add TURN group
            </button>
          </div>
          <label className={field}>
            STUN URL (one per line)
            <textarea className={input} rows={2} spellCheck={false} value={value.stunUrls}
              onChange={(event) => onChange({ ...value, stunUrls: event.target.value })} />
          </label>
          {value.turn.map(({ urls, audience }, index) => (
            <div key={index} className="space-y-2 rounded-lg border border-gray-200 p-2">
              <div className="flex items-center justify-between gap-2 text-xs font-medium text-gray-600">
                <span>TURN group {index + 1}</span>
                <button type="button" className={action} aria-label={"Remove TURN group " + (index + 1)}
                  onClick={() => onChange({ ...value, turn: value.turn.filter((_, position) => position !== index) })}>
                  Remove
                </button>
              </div>
              <div className="grid gap-2 sm:grid-cols-2">
                <label className={field}>
                  TURN URL (one per line)
                  <textarea className={input} rows={2} spellCheck={false} value={urls}
                    onChange={(event) => updateTurn(index, { urls: event.target.value })} />
                </label>
                <label className={field + " content-start"}>
                  Credential audience
                  <input className={input} type="text" spellCheck={false} autoComplete="off" value={audience}
                    onChange={(event) => updateTurn(index, { audience: event.target.value })} />
                </label>
              </div>
            </div>
          ))}
        </section>

        <dl className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1 border-t border-gray-100 pt-3 text-xs">
          <dt className="font-medium text-gray-700">WSS Relay URL</dt>
          <dd className="min-w-0 break-all text-gray-500">
            {relayUrl ? <code>{relayUrl}</code> : "Not advertised"}
          </dd>
        </dl>
      </fieldset>
    </details>
  );
}
