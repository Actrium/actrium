# CUDA on an ordinary single-card VM

Use `gpu.cuda` to request CUDA device access for any OCI Guest. This does
not grant file, network, stream or RPC access. Declare those separately.
The Verifier checks confidential compute evidence, policy and admission
independently. A device grant carries no hardware assurance. A protected
deployment must retain its protected launcher, approval and session checks.
Never retry a failed protected admission as an ordinary deployment.

## Ordinary VM prerequisites

Dedicate one Linux amd64 VM and one pool to a single NVIDIA GPU at index 0.
The ASP reserves the slot until Service deletion. The supervisor holds a
host lock through cleanup. It checks for existing compute clients and a
maximum 256 MiB idle allocation. This cannot exclude non-cooperating users
or schedulers. Do not use this configuration for MIG or a shared device.
Fence the node after failed cleanup until an operator checks it.

Use matching versions of the Agent, workload host and supervisor. Provision
rootless Syd, user namespaces, cgroup delegation, an image volume with hard
limits, and a reviewed application policy. The 4 GiB /tmp and /dev/shm
limits consume the Service memory budget. Confirm actual driver, namespace
and device bind compatibility on a dedicated node before scheduling.

## Prepare and register a release

1. Build a static Guest. Applications may supply their own signed
   `[workload.oci.env]` (for example `RENDER_SAMPLES = "64"`). The Host owns
   the ACTR_OCI_ namespace and GPU visibility settings. Put framework paths,
   offline flags and thread settings in the application. Keep private keys
   and credentials out of the manifest.
2. Sign the archive with the current Publisher and verify the final digest.
   Install a regular file under `/data/actr/packages/` as described in the
   [ASP instructions](../../crates/loran-asp/README.md). Allow read access
   to both systemd identities (`asp-agent` and `asp-service`) via a dedicated
   read group or equivalent ACL. Budget for the source, private copy,
   verification space, optional resources and unpacking.
3. Add `gpu.cuda` to the dedicated VM's host allowlist. The Agent removes
   the grant for remote packages. Register the local file from Loran Admin.
   Under `asp-agent`, inspection verifies the signed package, template and
   inventory with `/usr/bin/nvidia-smi`. Grant it read-only inventory access.
   Registration does not acquire the lock or approve the release for launch.
4. Before starting, provision the following operator-owned tree. Only the
   **workload** account needs access here. Root owns the paths including
   parents, with no group or other write access. Keep every nested resource
   immutable to the Guest. Verify the signed per-file digests and review
   any extracted runtime separately. Install fresh copies without writable
   links or open writer handles. Never modify the tree in place.

~~~text
/data/actr/standard-cuda/
  gpu0.lock                  one persistent host lock, never replace while live
  driver/                    selected ABI-compatible driver files
  <signed-archive-sha256>/
    approved                 ordinary-vm:<signed-archive-sha256>
    runtime/{usr,opt,etc}/   optional read-only runtime overlay
    data/                    optional read-only data tree
~~~

5. Install the approval file last, only for a release explicitly authorized
   for non-confidential operation. Use the exact lowercase SHA-256 of the
   signed archive. A bare digest from an older installation is insufficient.
   Self-contained GPU Guests need no runtime overlay or data directory.
   A read-only data request uses the host data grant if configured, otherwise
   the approved data tree. Writes still require a separate bounded writable
   host grant. No data request means no data mount.
6. Use a matching signed Front and exact dependency locks in Console.
   Validate competing placement, busy device rejection, startup, cancellation,
   deletion and recovery. Keep the source package in place for every start.
   Rebuild and re-sign any candidate that used the superseded experimental
   capability. Refresh its approval, registration and Front digest.
