import { useEffect, useState } from "react";
import { ServicePageLayout } from "../../components/layout/ServicePageLayout";
import { HowItWorks } from "../../components/ui/HowItWorks";
import { api, type AspStatus } from "../../lib/api";
import { AspManagement } from "./AspManagement";

function AgentEnrollmentDiagram() {
  return (
    <figure className="space-y-3">
      <div className="overflow-x-auto rounded-lg border border-gray-100 bg-gray-50 p-3">
        <svg
          viewBox="0 0 620 320"
          className="mx-auto block w-full min-w-[31rem] max-w-3xl text-gray-700"
          role="img"
          aria-labelledby="asp-enrollment-title asp-enrollment-description"
        >
          <title id="asp-enrollment-title">
            ASP Agent enrollment and authentication
          </title>
          <desc id="asp-enrollment-description">
            The Agent generates a key pair locally and sends a signed
            certificate request and invitation to ASP. ASP validates the request
            and returns a client certificate and resource pool ID. The Agent
            then connects using mutual TLS to poll for deployment tasks.
          </desc>
          <defs>
            <marker
              id="asp-enrollment-arrow"
              viewBox="0 0 10 10"
              refX="9"
              refY="5"
              markerWidth="6"
              markerHeight="6"
              orient="auto"
            >
              <path d="M 0 0 L 10 5 L 0 10 Z" className="fill-blue-600" />
            </marker>
          </defs>
          <g className="fill-none stroke-gray-300" strokeDasharray="4 4">
            <path d="M111 53V305 M509 53V305" />
          </g>
          <rect
            x="16"
            y="8"
            width="190"
            height="45"
            rx="8"
            className="fill-blue-50 stroke-blue-200"
          />
          <rect
            x="414"
            y="8"
            width="190"
            height="45"
            rx="8"
            className="fill-white stroke-gray-200"
          />
          <g
            textAnchor="middle"
            className="fill-gray-900 text-[15px] font-semibold"
          >
            <text x="111" y="36">
              ASP Agent
            </text>
            <text x="509" y="36">
              ASP Server
            </text>
          </g>
          <rect
            x="17"
            y="68"
            width="188"
            height="42"
            rx="6"
            className="fill-white stroke-gray-200"
          />
          <rect
            x="415"
            y="143"
            width="188"
            height="42"
            rx="6"
            className="fill-white stroke-gray-200"
          />
          <g textAnchor="middle" className="fill-current text-[13px]">
            <text x="111" y="85">
              Generate a key pair locally
            </text>
            <text x="111" y="101">
              Keep the private key local
            </text>
            <text x="509" y="160">
              Validate invitation and CSR
            </text>
            <text x="509" y="176">
              ASP CA signs the certificate
            </text>
          </g>
          <g
            className="stroke-blue-600"
            strokeWidth="1.5"
            markerEnd="url(#asp-enrollment-arrow)"
          >
            <line x1="111" y1="130" x2="509" y2="130" />
            <line x1="509" y1="218" x2="111" y2="218" />
            <line x1="111" y1="290" x2="509" y2="290" />
          </g>
          <g
            textAnchor="middle"
            className="fill-blue-700 text-[14px] font-medium"
          >
            <text x="310" y="120">
              One-time invitation + signed CSR
            </text>
            <text x="310" y="208">
              Client certificate + resource pool ID
            </text>
            <text x="310" y="280">
              mTLS long polling for deployment tasks
            </text>
          </g>
          <text
            x="310"
            y="254"
            textAnchor="middle"
            className="fill-gray-500 text-[13px]"
          >
            After enrollment
          </text>
        </svg>
      </div>
      <figcaption className="text-sm text-gray-600">
        The certificate signing request (CSR) carries the Agent's public key and
        proves the Agent holds the matching private key. During mutual TLS
        (mTLS), the Agent and ASP verify each other's identities.
      </figcaption>
    </figure>
  );
}

export function AspService() {
  const [check, setCheck] = useState(0);
  const [result, setResult] = useState<AspStatus | "loading" | "unavailable">(
    "loading",
  );

  useEffect(() => {
    const controller = new AbortController();
    api.getAspStatus(controller.signal).then(
      (status) => {
        if (!controller.signal.aborted) setResult(status);
      },
      () => {
        if (!controller.signal.aborted) setResult("unavailable");
      },
    );
    return () => controller.abort();
  }, [check]);

  const configured =
    typeof result === "object" && result.status === "configured"
      ? result
      : null;

  return (
    <ServicePageLayout
      title="Actr Service Provider"
      description="Manage Actr Services hosted by this Loran node."
    >
      {!configured && (
        <section className="space-y-3 rounded-xl border border-gray-200 bg-white p-5 text-sm">
          <div className="flex items-center justify-between gap-3">
            <h2 className="font-semibold text-gray-900">Connection</h2>
            <button
              type="button"
              className="rounded-lg border border-gray-200 px-3 py-1.5 text-sm font-medium text-gray-700 hover:bg-gray-50 disabled:opacity-50"
              disabled={result === "loading"}
              onClick={() => {
                setResult("loading");
                setCheck((current) => current + 1);
              }}
            >
              Refresh
            </button>
          </div>
          <div role="status" className="text-gray-600">
            {result === "loading" && <p>Checking the ASP connection…</p>}
            {result === "unavailable" && (
              <p className="text-red-700">Could not load ASP status.</p>
            )}
            {typeof result === "object" && result.status === "unconfigured" && (
              <p>
                Configure <code>services.asp</code> to enable ASP on this Loran
                node.
              </p>
            )}
          </div>
        </section>
      )}
      {configured && (
        <AspManagement
          aspUrl={configured.url}
          guide={
            <HowItWorks storageKey="asp" defaultExpanded={false}>
              <AgentEnrollmentDiagram />
              <ol className="ml-5 list-decimal space-y-4 text-sm text-gray-600 marker:font-semibold">
                <li className="space-y-2 pl-1">
                  <h3 className="font-semibold text-gray-900">
                    First enrollment
                  </h3>
                  <p>
                    In <strong>Resource pools → Add resource pool</strong>, name
                    the pool and click
                    <strong> Create invitation</strong>. Save the one-time
                    invitation in a file the Agent can read.
                  </p>
                  <p>Configure these settings before starting the Agent.</p>
                  <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
                    <dt>
                      <code>asp_url</code>
                    </dt>
                    <dd>The ASP HTTPS origin, including its port.</dd>
                    <dt>
                      <code>ca_certificate</code>
                    </dt>
                    <dd>
                      The PEM CA certificate used to verify the ASP server.
                    </dd>
                    <dt>
                      <code>invitation_file</code>
                    </dt>
                    <dd>The file containing the one-time invitation.</dd>
                    <dt>
                      <code>state</code>
                    </dt>
                    <dd>
                      A writable, persistent directory or Kubernetes PVC for the
                      Agent's identity and state.
                    </dd>
                  </dl>
                </li>
                <li className="space-y-1 pl-1">
                  <h3 className="font-semibold text-gray-900">
                    Enable placement
                  </h3>
                  <p>
                    Once the pool is online, open its <strong>Details</strong>{" "}
                    in <strong>Resource pools</strong> and click{" "}
                    <strong>Enable placement</strong> to let ASP schedule
                    Services there.
                  </p>
                </li>
                <li className="space-y-1 pl-1">
                  <h3 className="font-semibold text-gray-900">
                    Reuse enrollment on restart
                  </h3>
                  <p>
                    Restart the Agent with the same ASP origin and the same{" "}
                    <code>state</code> directory or PVC. It loads{" "}
                    <code>agent-key.pem</code> and{" "}
                    <code>agent-enrollment.json</code> to reuse its private key,
                    client certificate, and resource pool ID, then reconnects
                    through mTLS. The one-time invitation is only read during
                    enrollment.
                  </p>
                </li>
              </ol>
            </HowItWorks>
          }
        />
      )}
    </ServicePageLayout>
  );
}
