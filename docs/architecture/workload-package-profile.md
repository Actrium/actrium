# ACTR package profiles and managed workload configuration

A Package Profile describes the deployment fields of one published archive.
The Publisher signs the manifest and the profile with the same Ed25519
release key. The manifest covers the files by digest. After verifying the
final archive, Loran projects its manifest and privacy contract into a
profile containing the archive SHA-256, manifest SHA-256, Actr type, Workload
Profile and field definitions. Deployment values stay private to ASP.

## Reading a release

Use these anonymous GET requests against the configured HTTPS origin.
They support browser clients without cookies or an Admin token.

1. Read `/actr/publisher/v1/packages`. A signed profile is advertised as
   `profile_href`, a relative path. The `profile` field remains the runtime.
2. Read `/actr/publisher/v1/packages/{sha256}/profile` with the lowercase
   archive digest. The endpoint only serves committed profiles. A missing,
   untrusted or revoked profile returns 404. This request cannot fetch an
   archive or start a signing job.
3. Match `package.sha256`, `package.actr_type`, `package.workload_profile`
   and `signature.key_id` to the selected release. Resolve that exact key at
   `/registry/publishers/{publisher}/verifying-key?key_id={signing_key_id}`
   using the Publisher domain of the selected type. Its `public_key` uses
   standard Base64. Allow rotation by key ID and reject failed lookups.
4. Require `kind = "actr.package.profile"`, `schema_version = 1` and
   `signature.algorithm = "ed25519"`. Remove the entire `signature` member.
   Verify the unpadded Base64url `signature.value` over the UTF-8 JCS
   encoding of the remaining object. The signed `kind` identifies the
   profile. The archive signature still covers its original TOML manifest.

## Preparing a Service

Every new Service preparation requires a Package Profile signed by the
release key, including a Service with `fields: []`. A release without a
`profile_href` remains available for download. Admin disables it in the
Prepare picker. A link advertises a profile, and successful verification
enables the form. A missing document, invalid signature or revoked key
blocks preparation.

For an external source, Admin passes the registered `publisher_id` to the
authenticated ASP adapter. ASP reads the inventory and profile from that
origin, resolves the release key through the Registry and checks the
signature, digest, Actr type and runtime. This preview requires neither a
local Loran Package Store nor a download of the archive.

At Prepare, ASP independently verifies the current signed profile and the
archive, including cached archives. It derives the expected document from
the verified manifest and privacy contract. The entire unsigned document
and signing key ID must match. ASP validates the submitted values and
resource pool grants before reserving the Service. Inline application
creation performs the same checks for each new Service.

## Publisher declarations

The signed manifest declares scalar configuration fields under
`[workload.config]`. A `[workload.http.<alias>]` table identifies URL and
credential parameters by name. The host broker uses those fields. Other
fields reach the workload through `Context::workload_config()`
as a JSON object. Use `Context::http_request()` for a buffered request or
`Context::https_stream_open()` for a signed HTTPS stream. Both use the
same URL and credential bindings. The Host checks a separate stream grant
before sending an SSE request. See [deployment-bound HTTPS streams](wasm-https-streams.md#deployment-bound-https-streams).

Set `sensitive = true` on a string field when the workload needs a masked
input for its own credential. The workload can still read that field in its
instance configuration. For TypeScript Components, use `workloadConfig(ctx)`
and `httpRequest(alias, body, ctx)` from `@actrium/actr-workload`.

The project manifest accepted by `actr build` and `actr pkg sign` supports
these same tables. Keep `contracts/privacy.toml` under the directory containing
the project manifest when it declares HTTP bindings. The CLI includes the
contract in the signed file table and derives the capability requests from
the service's terminal rules.

Native packages use the same form and signed parameter declarations. Build the
dynamic library with an SDK that exports `actr_init_with_config_v1` when
delivering instance values. Managed HTTP terminal bindings require a Component
or OCI workload.

Add `net.http` or `net.https` to the required capabilities according to the
terminal schemes. Include `contracts/privacy.toml` as a signed contract.
Privacy Contract schema version 2 supports deployment destinations. A
terminal can declare a fixed `url` or use `destination = "deployment"` with
an explicit `scheme`. Each terminal declares its method, allowed data classes
and Bearer authentication requirement.

## Creating an application with inline Services

The authenticated `POST /admin/api/services/asp/applications` endpoint also
accepts an invite-only request with `request_id`, `name`, `template_id`,
`owner_device_public_key` and `services`. Each non-Front template reference
maps to a Service digest, pool ID, resource budget and optional workload
configuration. Console can supply `snapshot_id` as `console-<operation UUID
without hyphens>` to freeze its selection and keep the source template ID in
the signed App Profile.

ASP verifies each archive, reserves all placements in one transaction and
encrypts instance values. An identical retry recovers the same Service IDs.
The creation receipt includes the primary `service_id` and the
`dependency_services` map used for Owner authorization. Existing prepared
deployments use the original ID-based request.

## Loran and ASP configuration

Before upgrading, remove `services.packages.package_profile_signer` and set
`services.packages.release_signers` per Publisher. Each numeric Signer ID
must correspond to an active package key registered for that domain.
App and Publisher identity signing keys retain their separate roles.
The former authenticated `profile-keys` endpoint is superseded by the
Publisher Registry. The v1 JSON signing format is unchanged.

For existing archives and profiles signed with the former separate key,
configure the Publisher's active release signer and republish the Service.
Check that the inventory advertises `profile_href` for the new release and
refresh the Admin release list. For a named built-in Service, publish its
exact archive digest on the configured Loran origin. External Publishers
must upgrade their own inventory and publish matching signed profiles.
An archive-only store can still distribute signed packages without
configuration fields. Public reads never generate missing profiles.

Set `services.asp.workload_config_key_file` to a private file containing a
32-byte key encoded as hex. Keep the key available for prepared and running
instances. ASP encrypts the instance values and matching HTTP grants together
in the Service record. It uses a separate, derived HMAC key for idempotency.
The ASP Service API reports whether the Service is configured and omits both
the values and the grants. Protect the operator configuration file separately
because it contains the authorized URLs.

ASP derives grants for new managed WASM and OCI Services from the signed
contract and validated instance values. The Agent independently checks
the same grants against the downloaded package. For an HTTPS stream,
supply its bound URL and optional credential through Prepare Service.

Legacy HTTP pool grants are keyed by pool, package digest and alias.

```toml
[services.asp.http_terminals."<pool-uuid>"."<package-sha256>".model]
url = "https://model.example.com/v1/generate"
method = "POST"
data_classes = ["model_input"]
bearer = true

[services.asp.http_terminals."<pool-uuid>"."<package-sha256>".search]
url = "http://search.example.com/v1/query"
method = "POST"
data_classes = ["search_query"]
```

The broker checks exact grants, resolves the public destination, rejects
private addresses and redirects, and permits port 80 for HTTP and 443 for
HTTPS. Bearer credentials are only sent over HTTPS. OCI Hosts must also allow
the requested network capabilities in the resource pool’s OCI host template.

The Prepare Service form submits the fields with the selected release, pool
and resource budget. Before Loran publishes the Realm, ASP decrypts each
selected Service’s configuration and verifies that its grants still match
the pool’s current grants. ASP repeats these checks during provisioning and
when an Agent claims a start or restart task.

ASP adds the values and grants to the Agent response in memory. The Agent
writes the checked grants to `[hyper.egress]` in the private `actr.toml`. ASP
clears the encrypted configuration when the Service reaches `deleted` or
`canceled`. Releasing a temporary Application reservation leaves the prepared
Service and its configuration available for reuse.
