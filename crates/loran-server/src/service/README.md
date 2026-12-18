# loran-server service composition

`ServiceManager` is the composition root for Realm v1:

- Shared HTTP/HTTPS listener: Realm descriptor, Admin, Issuer, Signaling,
  Publisher Registry, Signer gRPC;
- ICE listener: STUN/TURN;
- Single SQLite schema v1;
- Router/certificate reload with bounded shutdown.

Public names are uniformly Signer and Publisher Registry. Internal file names `publisher.rs`, crate
`loran-publisher-registry` are historical implementation names only and should not appear in new configuration,
JSON, or documentation.

See architecture and lifecycle in
[`../../../../docs/ARCHITECTURE.md`](../../../../docs/ARCHITECTURE.md) and
[`../../../../docs/SERVICES.md`](../../../../docs/SERVICES.md).

### Realm Verifier

An enabled Realm publishes the Verifier HTTPS URL, Ed25519 public key and policy digest in its signed App Profile. The Issuer obtains a Realm-specific key from Signer when drafting or publishing the Profile. The Verifier uses that key to sign Actr conclusions.

Generate the WASM capability catalog next to the deployed executable. Use the deployed executable and the final signed macOS bundle to generate the Host manifests.

```sh
/path/to/actr verifier host-catalog > /path/to/host-capability-catalog.json
/path/to/actr verifier host-manifest > wasm-host.json
/path/to/actr verifier host-catalog --oci > /path/to/oci-host-capability-catalog.json
/path/to/actr verifier host-manifest --oci > oci-host.json
/path/to/actr verifier host-manifest --actrium-app /path/to/Actrium.app > keel-host.json
/path/to/actr verifier host-manifest --actrium-windows-dir /path/to/windows-payload > keel-windows-host.json
/path/to/actr verifier policy-digest rules.json
```

For OCI, run the export on the deployed Linux `actr` built with `oci-engine`.
Keep the OCI catalog next to the executable, separate from the WASM catalog.
Add `oci-host.json` to `host_manifest_files` and a matching `actr.container/1` entry to the
new policy's `host_catalogs`. The supervisor captures Guest stdout and stderr, so
Hyper also reports `host:oci.guest-log` for every OCI Guest. Do not declare it in
the package. Even an inbound-only service needs a policy classification for
both `actr.receive` and `host:oci.guest-log` to pass. Regenerate the OCI catalog
and manifest and update the policy digest when upgrading from an older catalog.
Review outbound permissions such as `actr.call`, `actr.stream.send`, `net.http` and
`net.https` for `POSSIBLE_EGRESS`. Unclassified permissions prevent a passing result.
A clean precheck covers the package declarations. It does not attest the running
container, supervisor or external runtime tools.

Generate the Windows manifest from the final installer payload or installed directory. It includes
the Windows capability catalog, application binaries, and RNW renderer and bundle. Use the actual
release payload so its digests match the evidence reported by the Host.

On an HTTPS Loran with the Authority and Issuer enabled and a reachable Signer, add `[services.verifier]` to start the Verifier. It can be ready with zero enabled Realms. Configure a versioned default once for the deployment. Each version needs a rules file and the matching manifest of every Host named by those rules. Relative paths resolve from the directory containing `loran.toml`.

```toml
[services.verifier]
default_policy = "v1"

[services.verifier.policies.v1]
rules_file = "verifier/v1/rules.json"
host_manifest_files = ["verifier/v1/wasm-host.json", "verifier/v1/keel-host.json"]
```

For internal testing, set `"host_build_digest": "*"` in a `host_catalogs` rule
to reuse its deployed manifest across rebuilds. The workload profile and
`catalog_digest` must still match exactly. Hosts still report their build
SHA-256. For each profile and catalog, configure either one wildcard or one
or more exact build digests. Mixing the two fails policy validation. A wildcard
accepts unlisted builds and caps the result at `PRECHECK_CONTROLLED`.
Keep a concrete SHA-256 to require an approved build.

Switching to a wildcard changes the policy digest. Publish a new policy version
and retain existing bindings. Subsequent builds with the same catalog require
no policy or manifest update.

ASP and AFP Admin bind the default version and policy digest when they create a Realm. The first signed App Profile advertises the HTTPS URL, the bound policy digest and the Realm-specific public key. The running service can accept evidence as soon as the App Profile is published and the Actr has valid credentials. Realm creation can be retried if the selected default or Signer is unavailable. The Verifier admin page shows the loaded default separately from the HTTPS service readiness, Realm bindings and signed Profile publication.

The admin page counts an active Realm as enabled only when its policy is loaded and its verified Profile matches the configured endpoint, provider, policy digest and current Signer public key. The authenticated `LookupNamedKeys` RPC never creates or rotates keys. Upgrade the Signer alongside the admin service. If the RPC is unavailable, key status is unverified and the Realm is excluded from the enabled count.

To change the default, add a new version, select it and retain the files and configuration entries for versions used by existing bindings. The new default applies to later creation. A Realm's binding is unavailable if its version is removed or its digest changes. For external domains, Loran can include the default in the unsigned creation draft. The domain key holder still signs and publishes the App Profile under the existing protocol.

Existing Realms and signed Profiles keep their configuration. Legacy per-Realm entries still work for Realms without a versioned binding. Without a selected default, only explicit per-Realm policies are used.

```toml
[services.verifier.realms."echo@loran.example"]
rules_file = "verifier/rules.json"
host_manifest_files = ["verifier/wasm-host.json", "verifier/keel-host.json", "verifier/keel-windows-host.json"]
```

Use `actr verifier realm-config echo@loran.example` to print the verified Profile's `[verifier]` section for an enrolled Service. The open-Service startup path obtains the section during its existing signed Profile fetch. The macOS Host projects it into each Realm Front's configuration.

Hyper submits state evidence to `POST /verifier/v1/actr-state`. Actrium Discovery reads the package graph from the signed App Profile, discovers exact-version candidates using the Realm's discovery ACL, and batches their Actr IDs in `POST /verifier/v1/application-assurance/query`. The Verifier checks the current Profile sequence, package types and discovery ACL before returning conclusions. The single-node `POST /verifier/v1/actr-assurance/query` can bind a detail query to a previously verified digest. Raw evidence is available to the reporting Actr and to an authorized Owner Front. The digest-bound query is also reserved for future peer authentication.

Assurance validation allows a signed issue time to be up to one second ahead of the local clock. The signed expiry is enforced without a grace period.

The Verifier returns `MEMBERS_UNCONFIRMED` for the application. Actrium verifies each signed node conclusion and summarizes the observed packages locally. An authenticated connection identifies its endpoints. The rest of the graph shows Profile declarations and discovered candidates. Missing instances, incomplete discovery or missing conclusions prevent a complete local precheck. Package verification requires a fixed digest in the signed App Profile. The Verifier checks `services.packages.artifacts` first. For Keel, WASM and OCI it can also check a published package in the local store.

After successful publication, Loran records the verified manifest, Keel components
and exact signing public key in SQLite under the archive SHA-256. Reports and
queries check the published index, segment presence and sizes, the current
Publisher Registry key and the reported permissions. An upload key alone cannot
establish trust. A missing record requires full verification before first use,
including for archives published before this change.

Routine prechecks skip payload reads. They cannot detect same-size corruption
of stored bytes. Downloads and runtime loading still verify package contents.
