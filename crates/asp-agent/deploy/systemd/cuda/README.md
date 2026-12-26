# Dedicated CUDA VM adapter

For a dedicated VM using the GPU supervisor contract from #945, choose this adapter explicitly as the OCI host template's syd-oci executable. Use Python 3.11 or newer. The script runs as the workload user. Keep it and the adjacent release.json in an operator-owned directory inaccessible for writing by the service.

Provision release.json with these keys.

- package and policy are the lowercase SHA-256 digests of the approved local archive and exact Syd policy bytes.
- runtime is the absolute path of the operator-owned Syd OCI executable. Include runtime_id, gpu, driver and overlay digests to partition cache reuse. Refresh the policy after a driver, GPU or runtime change.
- state and images match the host template. Use a dedicated quota-limited mount for cache and set cache_bytes to its ceiling. Keep private cache directories and remove stale ones only while idle. Do not use the same service account for other tenants.
- memory is the integer limit in bytes. The workload unit and child cgroup v2 must both enforce it. The service manager delegates a supervisor subgroup under system.slice and supplies deployment.json using LoadCredential.

The private user and network namespaces remain mandatory. A fixed createContainer hook invokes iproute2 in the container namespaces before pivot_root to bring up only lo. No external interface is added. Signed Guest settings may use /jit. Ensure the Syd policy applies the appropriate Landlock and path rules on that mount. The adapter checks the deployment, launch and policy bindings before delegating to Syd. It does not grant GPU admission or replace the supervisor's lease, policy or socket checks.

Run python3 -B -m unittest in this directory. Also test actual namespace creation, isolated IPC, incorrect bindings, cleanup, and cold and warm startup on an idle dedicated VM before opening scheduling.

## Preflight the package directory

For both systemd identities, grant read and traverse on the staging directory itself and read-only access to the selected package. The secure file opener first opens the directory read-only with O_DIRECTORY and O_NOFOLLOW. Being able to read a file by name with a traverse-only directory ACL does not establish that inspection will work. Keep writes exclusive to the operator and use a regular, single-link file.

From an operator shell, substitute the approved filename and check both accounts before requesting inspection.

```sh
set -eu
for account in asp-agent asp-service; do
    runuser -u "$account" -- python3 -IB - approved.actr <<'PY'
import os, stat, sys
root = "/data/actr/packages"
assert not os.access(root, os.W_OK)
directory = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
fd = os.open(sys.argv[1], os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
info = os.fstat(fd)
assert stat.S_ISREG(info.st_mode) and info.st_nlink == 1
assert not os.access(sys.argv[1], os.W_OK, dir_fd=directory)
PY
done
```
