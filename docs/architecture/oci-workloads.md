# Container workloads

An `actr.container/1` package carries one self-contained OCI Image Layout tar for
`linux/amd64` or `linux/arm64` in `bin/<name>.oci.tar`. Hyper executes a native
Guest that matches the Linux host architecture in a rootless Syd OCI container.
The executable is a static PIE binary built with the `actr-framework`
`oci-guest` feature. Its entry point awaits
`actr_framework::guest::oci::run(workload)`.

Build the CLI and supervisor with the `oci-engine` feature on Linux x86_64
or aarch64.
Install the `actr-oci-supervisor` binary from the same build as `actr` beside
the configured runtime tools. The OCI workflow uses Syd OCI 3.60.0. Syd declares GPL-3.0-only
and is installed separately from Actr. The runtime also needs umoci 0.4.7 or
an explicitly validated replacement, and
bubblewrap with unprivileged user namespace support.

## Protected, pool-local Services

A Realm uses the standard signed application selection. A Front and one
Service are the smallest example. A protected Service can also be a
non-primary entry alongside ordinary Services and other protected Services.
Use its exact package reference and a distinct Service ID for each placement.
The worker runs the Service without a Front process, a Front archive or a
Viewer credential.

Approve the selected Service under `actrium/asp-local-release/5`. The
approval binds its package reference, publisher, archive and manifest,
contract, model index, pool, resource budget and hardware policy. Include
the signed lock file if the manifest declares one. The ASP audience comes
from the configured ASP origin. Authenticate the Realm independently.
The target package in the signed AppProfile must explicitly set
`measured_rpc` to `true` and the Profile must contain the independently
trusted Realm Verifier configuration. Bind the exact Profile bytes, sequence
and target reference into the operator's `actrium/compute-deployment/4`
signature. The runtime admission uses the `actrium/compute-ticket/2` Guest
projection. Reissue earlier deployments and any affected signed approvals
before migration. The worker verifies the full ZIP64 archive, publisher
signature and resource inventory even when the digest is cached.

Readiness authorizes no caller. The protected browser path requires a
signed direct edge from the Front to the selected target, the live Realm
identity, an exact ACL and current authorization for the authenticated
channel. Protected Guest egress remains unavailable. Do
not use a transitive edge, a shared Actor type or a Realm wildcard as a grant.

### Authenticated RPC

The measured Service Hyper is part of the trusted computing base. Standard
clients use the normal FFI and RPC path; the Service receives plaintext in
Hyper and over its controlled local Guest IPC. There is no separate business
encryption layer, Browser-specific protected FFI, manually distributed peer
key, authorization socket, or session gateway. Treat Hyper and its signed
Runtime as trusted components of the approved measurement.

Relay RPC uses the end-to-end `Noise_XX_25519_ChaChaPoly_SHA256` channel.
WebRTC RPC uses SCTP over DTLS; its Actr Noise authentication exchange binds
both DTLS certificate fingerprints to the channel. Each endpoint's Hyper
holds its own Actr Ed25519 signing key and separate Noise X25519 key; the
WebRTC endpoint holds its DTLS private key. The Issuer certifies the public
Actr and Noise keys. The relay and signaling services do not hold those
endpoint private keys. The authenticated channel context contains the
endpoint public keys, Noise handshake hash, transcript, transport binding,
channel ID, generation and runtime identities.

Ordinary Actr communication does not require online Verifier RPC authorization;
only targets declared with `measured_rpc: true` in the signed App Profile
require it. Before dispatch to a measured target, each endpoint independently
queries the trusted Realm Verifier over HTTPS once at RPC admission and checks
its signed RPC authorization. The query binds the actual channel, caller, route
and invocation; measured authorization also binds the current Service instance,
deployment, Guest, GPU lease and runtime admission. Grants are not capped at
five seconds; their validity is bounded by the caller credential and current
runtime/report assurance deadlines. During execution, the transport pins the
granted channel and checks channel liveness and grant expiry locally through
sending and reply delivery, without periodic 1-second online Verifier
re-queries; a reconnect, changed instance, or expired authorization requires a
fresh grant at admission. A failed check or unavailable authority closes the
affected work instead of falling back to an ordinary or plaintext route.
Discovery status alone is not authorization.

An ordinary Realm Verifier configuration does not require online Verifier RPC
authorization for ordinary peers, though the endpoint can still issue an
ordinary grant without claiming measured execution when queried directly. A
Realm configured for measured runtime assurance requires the signed target
declaration (`measured_rpc: true`) and its configured measured Service; it
cannot silently issue an ordinary grant for that target. The current controlled
policy requires a non-Debug signed release. A Debug release cannot obtain that
controlled measured authorization.

The previous signed Guest and clients using the protected session protocol
are not wire compatible. Rebuild and re-sign the Guest package, rebuild clients
against the matching standard API, re-sign any signed client packages, and
reissue the signed Profile and deployment for the new protocol together.
Updating one side alone does not complete migration.

When a Profile requires measured RPC (`measured_rpc: true`), DataChunk sends
and adding or sending media tracks are currently denied, including to ordinary
peers. An RPC grant does not itself authorize general streaming.

## Build and sign

Export an uncompressed OCI Image Layout tar with a single image manifest and
all of its config and layer blobs. Include the root files `index.json` and
`oci-layout`, with blob files under `blobs/sha256/`. The image layers inside
the tar may use OCI tar or gzip media types. The manifest identifies the tar
and its execution settings.

```toml
[workload]
profile = "actr.container/1"
entry = "bin/echo.oci.tar"
rpc-contract = "contracts/echo.proto"

[workload.oci]
digest = "sha256:IMAGE_MANIFEST_DIGEST"
platform = "linux/amd64"
ipc = "actr.oci-ipc/1"
args = ["/app/echo"]

[host]
profile = "actr.oci-host/1"
api = "1.0.0"
required-capabilities = ["actr.receive"]

[[files]]
path = "bin/echo.oci.tar"
role = "workload"
media-type = "application/x-tar"
size = 0
sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
```

Set `platform = "linux/arm64"` for an AArch64 Guest. The image config and
any index descriptor platform must agree with the signed platform.

Declare the tar as the sole file with role `workload` and the signed RPC
Proto as a separate file with role `contract`. The normal `actr-package/2`
actr and signature tables are also required. The packer computes sizes,
hashes, and the publisher key ID. The signed workload digest identifies the
image manifest inside the tar.

```sh
actr pkg pack --manifest-path manifest.toml --payload-root . --key publisher-key.json --output service.actr
actr pkg verify --package service.actr --pubkey publisher-public.json
```

Verification uses a private archive snapshot and checks signed file hashes,
tar members, OCI descriptors, and layer DiffIDs. It can run without Syd or a
registry. On a cold start, `actr run` materializes the verified tar's OCI layout
and unpacks it to a read-only root filesystem. On a cache hit it reuses the
prepared filesystem after verifying the package.

## Deploy

Use an Issuer that supports the `actr.container/1` workload profile. Provision a non-root
service user with a writable delegated cgroup v2 subtree containing the
`cpu`, `memory`, and `pids` controllers. On AppArmor-restricted systems, grant
the selected Syd and extraction tools user namespace access through their
deployed executable profiles.

Provision a private state directory with space for short Unix socket paths.
Use a separate private cache volume with hard byte and inode limits. On a
cold start it must fit both the materialized image layout and the unpacked
root filesystem. For writable application data, provision a dedicated, bounded
data volume owned by the same service user. A finite volume is required for
extraction and writable data.

Set a static publisher anchor for offline package verification. Configure the
runtime separately from the package:

```toml
[package]
path = "service.actr"

[[trust]]
kind = "static"
pubkey_file = "publisher-public.json"

[hyper.oci]
syd-oci = "/opt/actr/bin/syd-oci"
umoci = "/usr/bin/umoci"
bubblewrap = "/usr/bin/bwrap"
supervisor = "/opt/actr/bin/actr-oci-supervisor"
state-dir = "/run/user/1000/actr-oci"
image-dir = "/var/lib/actr/oci-images"
policy = "/etc/actr/guest.syd-3"
cgroup-parent = "/sys/fs/cgroup/example-delegated-subtree"
package-sha256 = "WHOLE_SIGNED_ARCHIVE_SHA256"
allowed-capabilities = ["actr.receive"]
```

Guest log capture is disabled by default. To enable it, add
`host:oci.guest-log` to both the package's `required-capabilities` and the
deployment's `allowed-capabilities`. Hyper keeps authorized Guest output in
a capped, private `guest.log` inside the instance directory. This file is
outside the tracing and remote telemetry pipeline. Log chunks can be dropped
under load. Without the grant, both descriptors discard writes through a verified
write-only Linux null device. Syd diagnostics are disabled during OCI create. Hyper's own logs remain available.

The file also needs the usual Issuer, signaling, and Realm configuration.
Set `memory-limit-bytes` under `[hyper.oci]` to a positive hard memory limit
for the Guest. The default is 256 MiB. Use `swap-limit-bytes = 0` to disable
Guest swap, or set a positive byte limit. Omitting it leaves swap governed
by the delegated cgroup. These settings apply to Guest execution. Image
extraction uses its own bounded cgroup.

The Syd policy is a host-owned file, tailored to the Guest, and must grant the
Guest socket connection with `allow/net/connect+/run/actr/guest.sock`. When
Landlock is enabled, also add `allow/lock/connect+/run/actr/guest.sock` for
kernels supporting pathname Unix socket restrictions (Landlock ABI 9+). For
the Tokio Guest,
grant creation of Syd's `!eventpoll` and `!eventfd` pseudo-descriptors when
the policy confines descriptor creation. The Tokio signal driver also uses
an unnamed Unix socket pair, which Syd checks under the `!unnamed` bind ACL.
The Linux test policy also uses Landlock with scoped rules for the executable
and data directory. End the policy with `lock:on`. Hyper verifies the policy
annotation before starting the Guest. Syd filters environment variable names
such as those matching `*TOKEN*` by default. Keep filtering enabled and
allow only the exact name of a required non-secret variable with
`passenv+NAME` in the host policy before `lock:on`. Its value comes from
the signed `[workload.oci.env]` table. A Guest with fixed model paths can
read `/data/model.gguf` and `/data/tokenizer.json` directly from a read-only
mount.

```sh
actr oci doctor --config actr.toml
actr run --config actr.toml
actr oci gc --config actr.toml
```

Use the SHA-256 of the whole signed archive for the host grant. The
`[workload.oci].digest` field holds the OCI image manifest digest. Open Join
uses the same verified archive digest as the host grant.

For a Service serving an Actrium Front with Actr channel authentication
disabled, set `[service_authorization].front_package` to the signed Front
archive. The runtime verifies the Front and checks its Service binding against
the same verified OCI archive digest.

## Capabilities

| Package declaration | Host grant |
| --- | --- |
| `fs.data.read-only` | A private directory mounted read-only at `/data`. |
| `fs.data.read-write` | The same mount with explicitly granted write access and hard byte and inode limits. |
| `net.https` | Signed terminal aliases and matching host grants for exact URLs, methods, and data classes. |
| `actr.receive` | Signed local unary routes and existing Hyper inbound ACL checks. |
| `actr.call` | Signed dependency aliases, routes and locks, plus host grants for exact Actr identities. |
| `actr.stream.receive` | Register a DataStream callback for a deployment-granted peer. |
| `actr.stream.send` | Send DataChunks to deployment-granted peers from an active invocation. |

The two filesystem access modes are mutually exclusive. A data grant has
`path`, `access`, `max-bytes`, and `max-inodes` under `[hyper.oci.data]`.
Writable data persists on this volume across orderly restarts.

For HTTPS, add entries under `[[hyper.oci.https]]` with `alias`, `url`,
`method`, and `data-classes`. Guest code calls
`Context::https_request(alias, body)`. Hyper enforces the existing public HTTPS
broker policy, including TLS validation, bounded requests and responses, and
one fixed URL per terminal.

For WASM Component streams and Host-owned bearer credentials, see
[Scoped HTTPS streams for WASM Services](wasm-https-streams.md).

For Actr RPC, add entries under `[[hyper.oci.actrs]]` with `alias`, exact
`target` Actr ID, `actr-type`, target `package-sha256`,
`contract-fingerprint`, `routes`, and `data-classes`. Each tuple is asserted
by the deploying host and must match the signed dependency lock.
Set `allow-tell = true` to allow one-way sends on the granted routes. The OCI v1
Guest handles RETURN unary RPC and TELL on the reliable lane.

To grant DataStream access, add the corresponding required capabilities to the
signed manifest and the deployment's `allowed-capabilities`. Bind each direction
to a concrete Actr in the same Realm:

```toml
[[hyper.oci.streams]]
peer = "123.example@realm.example"
receive = true
send = false
```

`Context::register_stream` selects the invocation caller if it has a receive
grant, or the sole eligible receive peer otherwise. Register the stream before
requesting data from that peer. The sender must also pass Hyper's inbound
stream policy. With `[service_authorization]`, the policy accepts streams only
from the selected Front type and requires its package to grant stream sending
or attachment uploads. An OCI receive grant for a separate inference Actr
still requires an inbound policy that accepts that Actr.

Hyper delivers callbacks independently of RPC replies. A subscription can
outlive its registering invocation. Unregister stops new chunks from joining
the subscription. Already accepted chunks still run on the old callback while
the Guest session remains open. If a callback times out, Hyper fails the Guest
session and closes its subscriptions. Callbacks run without a new outbound
invocation scope.

`Context::send_data_chunk` supports reliable and latency-first stream lanes.
Sending requires both a signed send capability and a peer-specific send grant.
Deployments using a custom RPC egress policy cannot add OCI stream send grants
until that policy supports stream authorization. Stream IDs, chunk sizes,
subscriptions, and concurrent callback deliveries are bounded.

An SDK host can construct a Hyper with an explicit trust provider and use
`Node::attach_oci`, or verify once with `Hyper::verify_oci_package` and pass
that handle to `Node::attach_verified_oci` on the same Hyper instance.

## Troubleshooting

- Missing publisher trust, grant mismatches, unsupported protocol metadata, and
  failed OCI layer checks surface before Guest execution.
- An AMD64 userspace under OrbStack on Apple Silicon may report x86_64 while the
  Syd binary still returns `ENOSYS`. Qualify a Linux x86_64 kernel by testing the
  actual runtime. On Apple Silicon, use an OrbStack ARM64 Linux machine and
  a `linux/arm64` package.
- A caller deadline cancels that invocation's host operations. Hyper lets the
  Guest finish the in-flight IPC exchange within its own execution deadline so
  the next RPC can reuse the session. A transport failure or host deadline can
  still stop the Guest. If the caller loses the result after dispatch, use the
  operation ID in `DeliveryUncertain` to reconcile the outcome. When available,
  the supervisor's OOM report is included as the cause.
- If the supervisor cannot clean up an owned container, its private bundle
  remains available for inspection and reconciliation with `actr oci gc`.
  GC also reclaims abandoned unpack cgroups recorded in the private state
  directory after their processes stop.
- For systemd deployment, direct planned shutdown through Hyper before
  systemd's cgroup-wide termination. Keep cgroup-wide termination as the
  fallback for an unresponsive service.


## Run the Linux validation

The [OCI CI workflow](../../.github/workflows/ci-oci.yml) builds the Guest and
provides the procedure for signed local-package and capability tests. The test
launcher needs permission to create a transient delegated service and bounded
temporary volumes. It runs the workload as a non-root user. On ARM64, build
the static Guest for `aarch64-unknown-linux-gnu` and pass `--architecture arm64`
to `tests/e2e/actr/oci/make-layout.py`.

To compare OCI with Linked and DynClib, also enable the `dynclib-engine`
feature for the `oci_runtime_e2e` test. Build
`tests/e2e/actr/oci/bench-dynclib` and pass the resulting shared library as
`ACTR_OCI_BENCH_DYLIB` to the test launcher.
