import { useEffect, useState } from "react";
import { ServicePageLayout } from "../../components/layout/ServicePageLayout";
import { api, type VerifierStatus } from "../../lib/api";

const endpointDescriptions: Record<VerifierStatus["endpoints"][number]["operation"], string> = {
  submit_actr_state: "Submit signed Actr state evidence.",
  query_actr_assurance: "Query the signed assurance for one Actr.",
  query_application_assurance: "Query application and node assurances in one request.",
};

const profileLabels: Record<VerifierStatus["realms"][number]["profile_status"], string> = {
  missing_profile: "No published App Profile",
  unverified: "App Profile could not be verified",
  inactive: "App Profile inactive",
  missing_verifier: "Verifier configuration absent",
  out_of_date: "Published Verifier configuration or public key differs",
  key_missing: "Verifier signing key missing or retired",
  key_unverified: "Could not confirm the current Verifier key with Signer",
  published: "Verifier configuration published",
};

const card = "space-y-3 rounded-xl border border-gray-200 bg-white p-5";

export function VerifierService() {
  const [status, setStatus] = useState<VerifierStatus | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout> | undefined;

    async function refresh() {
      try {
        const result = await api.getVerifierStatus();
        if (active) {
          setStatus(result);
          setError("");
        }
      } catch (failure) {
        if (active) {
          setStatus(null);
          setError(failure instanceof Error ? failure.message : "Could not load Verifier status.");
        }
      } finally {
        if (active) timer = setTimeout(refresh, 10_000);
      }
    }

    void refresh();
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, []);

  return (
    <ServicePageLayout
      title="Verifier Service"
      description="Accepts signed Actr state reports and returns assurance conclusions over HTTPS."
    >
      {error && <p role="alert" className="rounded-lg border border-red-200 bg-red-50 p-4 text-sm text-red-700">{error}</p>}
      {!status && !error && <p className="text-sm text-gray-500">Loading Verifier status…</p>}
      {status && (
        <>
          <section aria-label="Verifier status" className="space-y-2">
            <div className="flex flex-wrap items-center gap-3">
              <span className={`rounded-full px-3 py-1 text-xs font-medium ${
                status.ready ? "bg-emerald-100 text-emerald-800"
                  : status.configured ? "bg-amber-100 text-amber-900" : "bg-gray-100 text-gray-700"
              }`}>
                {status.ready ? "Ready" : status.configured ? "Not ready" : "Disabled"}
              </span>
              <span className="text-sm text-gray-600">
                {status.enabled_realm_count} {status.enabled_realm_count === 1 ? "Realm" : "Realms"} enabled
              </span>
            </div>
            {!status.configured && (
              <p className="text-sm text-gray-600">Add <code>[services.verifier]</code> to the Loran configuration to enable the service.</p>
            )}
            {status.configured && !status.ready && (
              <p className="text-sm text-gray-600">
                {status.url
                  ? "HTTPS routes are mounted. Check the Issuer, database and Signer status."
                  : "Verifier routes require HTTPS, the Authority and the Issuer with a Signer."}
              </p>
            )}
          </section>

          {status.url && (
            <section aria-label="Service access" className={card}>
              <h2 className="font-semibold text-gray-800">Service access</h2>
              <div className="space-y-1 rounded-lg bg-gray-50 p-3">
                <p className="text-sm font-medium text-gray-600">HTTPS base URL</p>
                <code className="select-all break-all text-sm text-gray-900">{status.url}</code>
              </div>
              <p className="text-sm text-gray-600">
                Requests use <code>{status.content_type}</code> with an Actr credential and a signed request proof.
              </p>
              <ul className="divide-y divide-gray-100">
                {status.endpoints.map((endpoint) => (
                  <li key={endpoint.operation} className="space-y-1 py-3">
                    <div className="flex flex-wrap items-baseline gap-2 text-sm">
                      <span className="font-semibold text-blue-700">{endpoint.method}</span>
                      <code className="select-all break-all text-gray-800">{endpoint.url}</code>
                    </div>
                    <p className="text-sm text-gray-600">{endpointDescriptions[endpoint.operation]}</p>
                  </li>
                ))}
              </ul>
            </section>
          )}

          {status.configured && (
            <section aria-label="Default policy" className={card}>
              <h2 className="font-semibold text-gray-800">Default policy</h2>
              {status.default_policy ? (
                <div className="space-y-2 text-sm text-gray-600">
                  <p className="font-medium text-gray-800">
                    Version <code className="break-all">{status.default_policy.version}</code>
                    {" · "}{status.default_policy.digest ? "Loaded" : "Unavailable"}
                  </p>
                  {status.default_policy.digest ? (
                    <>
                      <code className="select-all break-all">{status.default_policy.digest}</code>
                      <p>New Realms are assigned this version when they are created.</p>
                    </>
                  ) : (
                    <p>New Realm creation requires this policy. Check the deployment configuration and the Host manifests.</p>
                  )}
                </div>
              ) : (
                <p className="text-sm text-gray-600">No default policy is configured for new Realms.</p>
              )}
            </section>
          )}

          <section aria-label="Realm policies" className={card}>
            <h2 className="font-semibold text-gray-800">Realm policies</h2>
            {status.realms.length === 0 ? (
              <p className="text-sm text-gray-600">No Realm policies to display.</p>
            ) : (
              <div className="overflow-x-auto">
                <table className="w-full text-left text-sm">
                  <thead className="text-gray-600">
                    <tr>
                      <th scope="col" className="py-2 pr-4">Realm</th>
                      <th scope="col" className="py-2 pr-4">Policy</th>
                      <th scope="col" className="py-2">Signed App Profile</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-gray-100 border-t border-gray-100">
                    {status.realms.map((realm) => (
                      <tr key={realm.realm}>
                        <th scope="row" className="break-all py-3 pr-4 font-medium text-gray-900">{realm.realm}</th>
                        <td className="space-y-1 py-3 pr-4 text-gray-700">
                          <div>{realm.policy_version ? `Version ${realm.policy_version}` : "Per-Realm configuration"}</div>
                          <div className="text-xs text-gray-500">
                            {realm.enabled ? "Enabled" : realm.policy_loaded ? "Loaded · Not enabled" : "Unavailable"}
                          </div>
                          {realm.policy_digest && (
                            <code className="block select-all break-all text-xs text-gray-500">{realm.policy_digest}</code>
                          )}
                        </td>
                        <td className="py-3 text-gray-700">
                          {profileLabels[realm.profile_status]}
                          {realm.profile_sequence !== null && <div className="text-xs text-gray-500">Sequence {realm.profile_sequence}</div>}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </section>
        </>
      )}
    </ServicePageLayout>
  );
}
