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
/path/to/actr verifier host-manifest --actrium-app /path/to/Actrium.app > keel-host.json
/path/to/actr verifier host-manifest --actrium-windows-dir /path/to/windows-payload > keel-windows-host.json
/path/to/actr verifier policy-digest rules.json
```

Generate the Windows manifest from the final installer payload or installed directory. It includes
the Windows capability catalog, application binaries, and RNW renderer and bundle. Use the actual
release payload so its digests match the evidence reported by the Host.

Add the policy and Host manifests to the HTTPS Loran configuration. Relative paths resolve from the directory containing `loran.toml`.

```toml
[services.verifier.realms."echo@loran.example"]
rules_file = "verifier/rules.json"
host_manifest_files = ["verifier/wasm-host.json", "verifier/keel-host.json", "verifier/keel-windows-host.json"]
```

Use `actr verifier realm-config echo@loran.example` to print the verified Profile's `[verifier]` section for an enrolled Service. The open-Service startup path obtains the section during its existing signed Profile fetch. The macOS Host projects it into each Realm Front's configuration.

Hyper submits state evidence to `POST /verifier/v1/actr-state`. Actrium Discovery reads the package graph from the signed App Profile, discovers exact-version candidates using the Realm's discovery ACL, and batches their Actr IDs in `POST /verifier/v1/application-assurance/query`. The Verifier checks the current Profile sequence, package types and discovery ACL before returning conclusions. The single-node `POST /verifier/v1/actr-assurance/query` can bind a detail query to a previously verified digest. Raw evidence is available to the reporting Actr and to an authorized Owner Front. The digest-bound query is also reserved for future peer authentication.

Assurance validation allows a signed issue time to be up to one second ahead of the local clock. The signed expiry is enforced without a grace period.

The Verifier returns `MEMBERS_UNCONFIRMED` for the application. Actrium verifies each signed node conclusion and summarizes the observed packages locally. An authenticated connection identifies its endpoints. The rest of the graph shows Profile declarations and discovered candidates. Missing instances, incomplete discovery or missing conclusions prevent a complete local precheck. Package verification uses the archives in `services.packages.artifacts` and their signed Profile digests.
