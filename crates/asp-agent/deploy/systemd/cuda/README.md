# Dedicated CUDA VM adapter

For a dedicated VM using the GPU supervisor contract from #945, choose this adapter explicitly as the OCI host template's syd-oci executable. Use Python 3.11 or newer. The script runs as the workload user. Keep it and the adjacent release.json in an operator-owned directory inaccessible for writing by the service.

Provision release.json with these keys.

- package and policy are the lowercase SHA-256 digests of the approved local archive and exact Syd policy bytes.
- runtime is the absolute path of the operator-owned Syd OCI executable. Include runtime_id, gpu, driver and overlay digests to partition cache reuse. Refresh the policy after a driver, GPU or runtime change.
- state and images match the host template. Use a dedicated quota-limited mount for cache and set cache_bytes to its ceiling. Keep private cache directories and remove stale ones only while idle. Do not use the same service account for other tenants.
- memory is the integer limit in bytes. The workload unit and child cgroup v2 must both enforce it. The service manager delegates a supervisor subgroup under system.slice and supplies deployment.json using LoadCredential.

The private user and network namespaces remain mandatory. A fixed createContainer hook invokes iproute2 in the container namespaces before pivot_root to bring up only lo. No external interface is added. Signed Guest settings may use /jit. Ensure the Syd policy applies the appropriate Landlock and path rules on that mount. The adapter checks the deployment, launch and policy bindings before delegating to Syd. It does not grant GPU admission or replace the supervisor's lease, policy or socket checks.

Run python3 -B -m unittest in this directory. Also test actual namespace creation, isolated IPC, incorrect bindings, cleanup, and cold and warm startup on an idle dedicated VM before opening scheduling.
