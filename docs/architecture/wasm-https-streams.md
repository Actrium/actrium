# Scoped HTTPS streams for WASM Services

A WASM Component can read an SSE response with `Context::https_stream_open`,
`https_stream_read`, and `https_stream_close`. The Host owns the connection and
binds each handle to the Service and authenticated caller. The first valid read
starts the request. An empty nonterminal batch keeps the same cursor; retrying
the previous cursor replays the last delivered batch. Close the handle after
completion or cancellation.

If the Host rebuilds a failed WASM Store, it closes active streams. For a
request that may already have caused upstream side effects, the original
caller can read its terminal `DeliveryUncertain` result and operation ID for
up to 30 seconds after the failure.

Streaming grants are supported for foreground `actr run` and embedded Hosts.
Loran ASP derives streaming grants from the signed terminal for managed
WASM and OCI Services. The Agent verifies the grants against the downloaded
package and writes them to the instance's runtime configuration.

The Host requires `actr:workload@0.9.0`. Rebuild and redeploy all older
Components with the current SDK, including those that do not use HTTPS.
The WIT replaces `https-request` with `https-request-once` for buffered
responses and adds typed imports for opening, reading, and closing streams.

## Fixed URL and Host environment

The signed package must request `net.https` and declare a terminal in its
Privacy Contract. This example fixes the URL in the signed contract.

```toml
[[privacy_contract.terminal]]
alias = "model"
source = "responses"
url = "https://model.example.com/v1/responses"
method = "POST"
required = true
streaming = true
bearer = true
data_classes = ["private"]
```

The terminal's source must be a declared local Actr role. URLs use HTTPS on
port 443, without embedded credentials, and resolve only to public addresses.
The Host validates TLS and does not follow redirects.

For a foreground `actr run`, supply the matching Host grant in `actr.toml`:

```toml
[hyper.egress]
realm = "example@realm.example"
source_sha256 = "<signed-service-package-sha256>"
dependencies = {}

[hyper.egress.streaming_https.model]
url = "https://model.example.com/v1/responses"
method = "POST"
data_classes = ["private"]
bearer_token_env = "MODEL_API_KEY"
```

Replace the placeholder digest with the SHA-256 of the entire signed package.
Set `MODEL_API_KEY` in the Host process environment, then run
`actr run --config actr.toml` with a WASM-enabled binary.

For unbound ASP streams the Agent writes this section automatically. The variable
name for a signed Bearer stream is `ACTR_BEARER_<package-sha256>_<alias-sha256>`
using lowercase hex digests of the archive and the UTF-8 alias. Set its value
in the workload Host environment. Repacking the archive changes this name.

The Host reads and injects the bearer credential; it is not passed to the
Guest. For an endpoint without authentication, sign the terminal with
`bearer = false` and omit `bearer_token_env` from the Host grant. A mismatch
between the signed terminal and Host grant is rejected.

## Deployment-bound HTTPS streams

Use the same `model` alias and stream imports. To choose the endpoint at
deployment, set `schema_version = 2` in the Privacy Contract and replace the
terminal's `url` with `destination = "deployment"` and `scheme = "https"`.
Keep `streaming = true`. To restrict deployments to a single URL, keep the
signed `url` instead. The submitted URL must then match it.

Declare the following fields in the package manifest.

```toml
[workload.config]
model_url = { type = "string", required = true }
model_key = { type = "string", required = true, sensitive = true }

[workload.http.model]
url_param = "model_url"
credential_param = "model_key"
```

Enter the complete request URL, including its path, and the token in Prepare
Service. The Host removes both bound values from the Guest configuration.
ASP issues a `streaming_https` grant for the resolved URL. It carries
`stream_binding = "url_and_bearer"` and no token or environment variable.
For an anonymous stream, set `bearer = false`, omit the key field and
`credential_param`, and use `stream_binding = "url_only"`.

For foreground deployments, provide the values in `[hyper.workload_config]`
and set the matching `stream_binding` in `[hyper.egress.streaming_https.model]`.
Omit `bearer_token_env`. A missing deployment credential fails the request
without consulting the Host environment. Embedded policies must explicitly
authorize the binding through `EgressPolicy::authorize_bound_stream`.

Upgrade the Host, Agent, ASP and packaging tools before deploying a bound
stream. Existing fixed streams and buffered requests keep their configuration.

## Stream limits

Requests are limited to 3 MiB. The Host bounds concurrent streams, buffered
chunks, total response bytes, idle time, and lifetime; a policy can impose an
earlier expiry or revoke its permit. Embedded Hosts can provide a custom
`EgressPolicy` and return a Host environment variable name through
`https_stream_bearer_env`.
