# Standard CUDA for one ordinary VM pool

The signed capability `gpu.cuda.standard` is for non-confidential Linux amd64
workloads. It is mutually exclusive with `gpu.cuda`. The latter still requires
the confidential runtime. Ordinary CUDA does not attest the device, encrypt
Guest memory, or provide an inner confidential RPC session.

## Operator prerequisites

Dedicate one Linux VM, one pool and the entire NVIDIA card at index 0.
Do not share the VM with non-cooperating GPU schedulers, MIG partitions
or other users of that device. The ASP reservation covers the service until
deletion. The host lock covers cooperating supervisors through cleanup.
A check of compute clients and a 256 MiB maximum baseline allocation
cannot prevent an unrelated CUDA application starting after the check.

Use matching versions of the Agent, workload, OCI host and supervisor.
Provide working rootless Syd, user namespaces, cgroup delegation, a private
quota-limited image volume and a host-managed policy. Test on a dedicated
node before enabling scheduling. Do not disable host security controls.
The workload must have access to the four specified GPU character devices,
the inventory command and the reviewed read-only directories. Limit that
access to its dedicated service account. Confirm NVIDIA driver compatibility
and the runtime's user namespace and device bind support on the actual host.

## Prepare one signed release

1. Build a static amd64 Guest with the standard CUDA capability,
   `fs.data.read-only`, and an empty OCI environment. Use the Publisher
   signing process. Review all executable code, driver ABI and extracted
   resources. Never authorize a digest reported by an untrusted client.
2. Place the signed regular archive in `/data/actr/packages/` as documented
   in the [ASP instructions](../../crates/loran-asp/README.md). Keep a
   copy available for every start. Increase the **dedicated** template's
   package limit and storage reservation to cover its full signed size.
3. In an isolated unprivileged builder validate the signed archive digest,
   manifest, signature, per-file hashes and safe entry names before extracting.
   For the Qwen4 Office variant use the paired hub's prepare_standard.py.
   Review the staged output. Install a fresh independent operator-controlled
   copy. Never promote a user-writable directory, writable link or existing
   user file descriptor into a trusted mount. Do not modify assets in place.
4. Use this exact layout. Root owns the tree, including every parent,
   and only root may write. All nested content must be immutable to the
   workload. Use regular files for the lock and approval, with no links.
   Create the lock once per host and never replace it while in use.
   Install the approved marker last. Its contents are the final signed
   archive SHA-256 as lowercase hex followed by a newline.

~~~text
/data/actr/standard-cuda/
  gpu0.lock
  driver/                   matching driver libraries and nvidia-smi
  <archive-sha256>/
    approved
    runtime/usr/            verified offline runtime image
    runtime/opt/
    runtime/etc/
    data/model/             verified signed model files
~~~

For Qwen4 the runtime's signed driver aliases resolve below /run/driver.
Provide the exact SONAMEs referenced by that runtime, including libcuda,
NVML, PTX JIT, NVVM, GPU compiler and allocator. Do not bind the host's
entire /usr or /dev. The supervisor checks device occupancy with an
absolute nvidia-smi path, refuses ambiguous output and holds the slot
until the OCI child is stopped and cleanup has run. On supervisor crash
or cleanup error, fence the node until no dependent processes remain.

5. Add `gpu.cuda.standard` and the ordinary data/RPC grants to the host
   allowed capabilities. The standard mode selects only the fixed
   digest-specific read-only data directory. Public-network downloads
   cannot receive the standard capability through the ASP VM template.
   The private 4 GiB /tmp and /dev/shm mounts consume the service's memory
   budget. Allow adequate memory and enough process quota for inference.
6. Register the archive from Loran Admin. Inspection verifies the Publisher,
   exact package, host grant, idle device and staged assets, and reports
   the device name and memory for this pool. Create an application from
   a Front bound to the standard package and the matching dependency locks.
   A missing pack, busy GPU, invalid grant or mismatched digest must fail
   closed. Test a competing placement, startup with an external GPU user,
   worker crash, cancellation and deletion before a production rollout.

The deployment unit remains ordinary OCI. The operator-provisioned asset
copy is additional to the signed package, private copy and temporary
verification space. Revalidate and stage a separate tree for each digest.
No raw device path, host directory or driver name is part of the application
request.
