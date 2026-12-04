# Actr Service Provider

Loran hosts ASP in the same process with a dedicated HTTPS listener. A resource pool is either one Kubernetes
cluster or one Linux VM. An ASP Agent enrolls over HTTPS, then uses outbound
mTLS to report capacity, claim operations, and report results. Kubernetes API
credentials stay in the Agent pod. The ASP dashboard uses a local Argon2id
administrator password and HTTPS-only session cookies.

## Build and stage the built-in catalog

From the Actrium workspace, build the Service Worker assets before building
`actr`. Use a Linux build environment for binaries destined for the images.

```sh
bash packages/actr-web/scripts/sync-cli-assets.sh --build
cargo build --locked --release -p loran-server --bin loran
cargo build --locked --release -p actr-service-provider --bins
cargo build --locked --release -p actr-cli --bin actr --features wasm-engine,oci-engine
cargo build --locked --release -p actr-hyper --bin actr-oci-supervisor --features oci-engine
```

Build the OCI workload for the intended Linux architecture with a statically
linked libc. The OCI image layout contains just this guest executable. For
example, on an amd64 Linux builder with the musl toolchain:

```sh
cargo build --locked --release -p actr-framework --example asp_echo_oci \
  --features oci-guest --target x86_64-unknown-linux-musl
```

Stage the built-in release with a Publisher identity accepted by the target
Loran. The signing key is used only on the build host. The build script reuses
the workspace Echo Component and Actrium Echo UI, packs each matching pair,
and runs the package verifier before publishing the catalog directory.

```sh
(cd packages/keel && bun install --frozen-lockfile)
(cd examples/actrium/echo/app && bun install)
python3 crates/actr-service-provider/deploy/build-bundled-echo.py \
  --publisher publisher.example.test --version 1.0.0 \
  --key /private/build/echo-signing-key.json \
  --public-key /private/build/echo-public-key.json \
  --actr target/release/actr --stage target/release/asp-stage-catalog \
  --oci-guest target/x86_64-unknown-linux-musl/release/examples/asp_echo_oci \
  --oci-architecture amd64 --output crates/actr-service-provider/deploy/catalog
```

The published catalog maps each release to immutable archive bytes. Preserve
previous releases in the catalog and image while any deployment depends on
their digests. For a WASM-only staging run, omit the OCI guest options.

## Enable ASP in Loran

Configure `[services.asp]` in `loran.toml`. Loran starts ASP and stops it on
shutdown. The separate HTTPS port terminates Agent client certificates
while the primary Loran listener continues to serve Loran Admin and Issuer.
Keep the port reachable from Agents. Restart Loran after changing this section.

```toml
[services.asp]
listen = "0.0.0.0:8443"
public_url = "https://asp.example.com:8443"
database = "/var/lib/loran/asp/asp.sqlite3"
# Omit catalog to deploy from Loran's published package catalog only.
catalog = "/etc/loran/asp/catalog"
admin_password_hash = "/etc/loran/asp/admin.argon2"
tls_certificate = "/etc/loran/asp/server.pem"
tls_private_key = "/etc/loran/asp/server-key.pem"
agent_ca = "/etc/loran/asp/agent-ca.pem"
agent_ca_key = "/etc/loran/asp/agent-ca-key.pem"
loran_url = "https://loran.example.com"
loran_password_file = "/etc/loran/asp/loran-password"
loran_ca = "/etc/loran/asp/loran-ca.pem"
realm_signing_keys = "/etc/loran/asp/realm-signing-keys.json"
```

Provide the same trusted AFP Realm signing keys advertised by Loran, and
provide the Loran admin password for ASP's Realm API calls. The optional
`loran_ca` file adds a trust root for those calls. Generate the console hash
with `asp-password-hash`, which reads the password on standard input. Keep the
keys and password file private to the Loran runtime user.

Place the Linux binaries `asp-agent` and `actr` in `deploy/dist`. Build the Workload
CLI on Linux with the features required by the image:

```sh
cargo build --locked -p actr-cli --bin actr --features wasm-engine,dynclib-engine
```

For an OCI Workload image, also enable `oci-engine` and run `actr oci doctor`
with the host configuration after bootstrapping the selected node. For the
Agent image, supply a `kubectl` compatible with the managed cluster. Use
`deploy` as the Docker build context and select the `agent` or `workload` target.

## Enroll a resource pool

1. Sign in to ASP and create a one-time invitation for the pool.
2. For Kubernetes, create a Secret in a dedicated managed namespace with
   `asp-ca.pem` and `invitation`. Install the Helm chart with the ASP HTTPS
   origin, this Secret, Agent and Workload images, the allowed StorageClass,
   and a ConfigMap containing an executable storage reclamation verifier.
   The verifier receives the bound volume name and PVC UID and must succeed
   only after confirming backend reclamation. The StorageClass must have
   `Delete` reclaim policy.
3. For a VM, create a dedicated Linux account with a persistent systemd user
   manager. Install the user units in `deploy/systemd`, copy the sample Agent
   config into `~/.config/asp/agent.toml`, and provision the CA and invitation
   files. The Agent state path must match the Workload unit's state path.
4. Approve the connected pool in ASP. Keep Agent state on a persistent volume
   or directory to preserve the pool identity and operation journal.

The capacity in Agent settings is the administrator's placement budget for
that pool. ASP reserves CPU, memory and storage per Service profile.
Kubernetes makes the final scheduling decision.

- WASM Component is available on the standard Workload image. To advertise
  Native, build the standard Workload image with an `actr` binary that enables
  `dynclib-engine`, and set `nativeEnabled=true`. Publish Native packages for
  the pool's architecture and the Workload image's host ABI. Native executes
  inside the same non-root Pod boundary as WASM, with no ServiceAccount token.
- To advertise Actor Container, set `ociConfigMap`, `ociRuntimeImage`,
  `ociNodeHostname` and `ociAppArmorProfile`. Provision the selected node for
  rootless Syd and delegated cgroup v2. The OCI image must provide
  `asp-agent`, an OCI-enabled `actr`, the Hyper supervisor, Syd, bubblewrap,
  umoci and the host policy. The ConfigMap contains `oci-host.toml` (the
  contents of `[hyper.oci]`, with the package digest supplied at launch)
  and `bootstrap.sh`. The trusted bootstrap receives the deployment JSON
  path and persistent state path as its two arguments. It must establish
  the cgroups and bounded image filesystem, then drop privileges before
  executing `asp-agent workload`. The sample in
  `deploy/kubernetes-oci-bootstrap.sh` uses `/tmp/asp-oci/runtime` for OCI
  state, a bounded tmpfs at `/tmp/asp-oci/images`, and a cgroup parent at
  `/sys/fs/cgroup/asp-delegate`. Set those paths in the host TOML when
  using the sample. The OCI profile is advertised while its
  configured node is Ready and schedulable. For a VM, provision OCI host
  prerequisites and set `oci_template` to the corresponding TOML file.

## Use an actr publisher

In **actr publisher**, add a Console HTTPS origin and pin its Ed25519
public key as Base64. Supply the Console administrator password if its release
inventory requires local sign-in. ASP keeps the credential in its private state
database. Archive downloads use the Publisher's digest route without the
inventory session.

Choose the Publisher under **Prepare Service** and select a published digest.
ASP checks the archive size, SHA-256, manifest identity, profile, and signature
before publishing the verified copy in its cache. A Service may be prepared
without a Front. Select a matching Front when preparing or from the prepared
Service's details before reserving a resource pool for initialization.

## Deploy and verify

In Loran Admin, open **Services → ASP** and click **Prepare Service** for
each Service in the application template. Preparation verifies and caches
the selected Service release. In **Applications**, choose **Create with
prepared Service**, select the template, match each Service package to a
prepared release, and choose an online pool. Applications with multiple
managed Services require an Open Realm.

Loran creates the Realm and persists its signed Realm Profile before sending
the deployment to ASP over HTTPS with a stable operation ID. ASP verifies
the Profile and reserves the selected Services together. It starts each
Service after its declared dependencies report their Actr IDs. The Agent
receives the signed Profile through its mTLS poll response and reads the
Realm, Issuer, and signaling endpoint from it. Invite-only Service
credentials travel in a separate field.

The Agent starts the selected Service package. Actrium loads the Front
identified by the Profile. For newly created managed Applications, each
Service's runtime ACL allows same-Realm peers at both ends of every direct
dependency edge. Managed WASM Services use their signed egress contracts
and the assigned dependency Actr IDs to constrain outbound business calls.

Operators can grant an exact public HTTPS GET terminal already declared by
the signed Service package. Set the source package digest, terminal alias
and exact URL in Loran configuration. For example, the published Notes
Search Notebook release declares the Japan Meteorological Agency forecast.

```toml
[services.asp.public_https."3edefb4d2bd49edd39bf475938c61579c12137c1e5811e03b74951bae6917e56"]
tokyo-weather = "https://www.jma.go.jp/bosai/forecast/data/forecast/130000.json"
```

Each deployment snapshots the approved terminals. The runtime checks the
signed contract and enforces the public network and response size limits.

Once the Service is running and its deployment matches the current Realm
Profile, use **Open in Actrium** on the application page. For an invite-only
Realm with no active Owner, retrieve the initial invitation from the same page.

Prepare one built-in release in the dashboard, reserve it on an enabled
resource pool, and initialize it with the desired Realm membership policy.
Open the reported explicit `actr://` address in Actrium. In invite-only mode,
redeem the initial Owner invitation shown by ASP. The managed Service uses a
separate, package-scoped Realm client key. Send an Echo message through the
Front in Actrium.

Record the selected pool, Realm, Actr ID and echoed message. Stop and restart
the instance to verify the same identity and retained state. Then delete it
and check that reclamation and Realm retirement complete in its Operation.

The managed Issuer endpoint replays the same signed registration body with a
fresh Realm proof to recover the same Actr ID. Use the Actrium CLI built with
this workspace so managed workloads use this endpoint. The regular
registration endpoint continues to allocate new Actr identities.
