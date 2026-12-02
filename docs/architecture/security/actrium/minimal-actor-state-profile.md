# Minimal Actor state profile

This profile supplies a state binding for WASM and OCI Service assurance
flows. A trusted Service Host supplies the fingerprints for the actual run;
each fingerprint is a 32-byte SHA-256 digest. The instance configuration
includes resolved deployment settings. The effective capability fingerprint
represents the runtime grants and effective egress policy. The workload loader
and broker own the individual measurement profiles.

An OCI run also binds these workload-specific fingerprints:

- **Image manifest:** the digest of the OCI image manifest selected and verified
  from the signed package. The common package fingerprint identifies the whole
  verified package, not just its image.
- **Runtime configuration:** the effective OCI launch configuration, including
  the selected platform and IPC profile, arguments, environment, mounts and
  access modes, namespaces, user mappings, and resource limits.
- **Sandbox policy:** the exact Syd policy applied to that run.
- **Host environment:** the runtime and supervisor identity and the Host
  environment facts on which the measured isolation depends, including kernel
  and enabled isolation mechanisms.

The effective capability fingerprint must also cover OCI data access and the
effective Actor, stream, and HTTPS grants, including their targets and scopes.
A Host must not substitute an empty, assumed, or stale measurement for an
unknown fact. The component profiles must specify deterministic encodings and
obtain the configuration and policy actually used at launch. In particular,
hashing a policy pathname does not measure the policy contents. A digest alone
does not prove that a sandbox was enforced or that a workload is `CONTROLLED`.
All-zero fingerprints are reserved for absent measurements and cannot be
committed, including for the common WASM and OCI fingerprints.

## Encoding

Compute SHA-256 over a compact UTF-8 JSON array of ordered strings:

1. The layout identifier `actrium.actor-state/2`
2. The canonical ActorId used by the Service session
3. The revision in decimal, with no leading zeroes
4. The lowercase hexadecimal package fingerprint
5. The lowercase hexadecimal instance configuration fingerprint
6. The lowercase hexadecimal effective capability fingerprint
7. The workload kind: `wasm` or `oci`

For `oci`, append these lowercase hexadecimal fingerprints in order:

8. The OCI image manifest digest
9. The effective OCI runtime configuration fingerprint
10. The applied Syd policy fingerprint
11. The Host environment fingerprint

For `actor-1` at revision 1, with the three common fingerprints filled with
bytes `01`, `02`, and `03`, the WASM digest is
`e5ce8ee19519a85d2029bdb10fb29ccb929f09218239e6192f39e7ec21cf4317`.
With OCI fingerprints filled with `04`, `05`, `06`, and `07`, respectively,
the OCI digest is
`b22ada055d98cc8b02d6743edc2b49d6c58c616537f69242df0f37748e7a5f66`.

## Commit and publication

A managed Host starts a new runtime generation through
`LifecycleService::restart`. After loading the workload and applying its
policy, it calls `mark_running_with_actor_state` with that generation and the
appropriate fingerprints. The lifecycle manager increments the last revision
and stores it with the digest in the same atomic write as the Running
transition. Stopped runs retain the last commit for the next revision. An
unmeasured start publishes no committed digest, and a corrupt prior commit
prevents a measured start from silently restarting the revision history.

For session publication the Host binds its session registry with
`LifecycleService::with_session_service` before serving requests. Binding
closes admission. Only a successfully persisted Running transition opens it,
including for unmeasured runs. A measured start checks that the package
fingerprint matches both the instance's registered Service package and the
session configuration. The registered digest is 64 hexadecimal characters,
optionally prefixed with `sha256:`.

Stop, restart, suspend and loss of the lifecycle owner close admission on
every registry handle and retire the old leases. A lifecycle resume requires
a suspended runtime owned by the same manager. It keeps the generation and
revision and opens admission for a fresh Attach.

The registry stays closed if the Running record was renamed but the parent
directory could not be synced. The owning Host can retry the same operation
for the same generation and measurements. The retry syncs and publishes the
existing record without starting the workload again or incrementing the
revision. An interrupted stop can likewise be retried with admission closed.

Privacy policies receive the committed digest when evaluating a measured run.
Their decision must cover that exact state before its capabilities or assurance
can be used. Signed Attach, Takeover and Resume responses carry the Host's
measurement in the optional `committed_actor_state_digest` field. A measured
reply must also name the same digest in its privacy decision. An unmeasured
reply omits the committed field even when its policy supplies a digest.
Hyper retains the committed field after verifying the Service proof. A future
assurance query must establish freshness against the then-current digest.

This profile covers local restart and configuration rollback under the same
ActorId. Actual WASM and OCI measurements and production launch wiring are
follow-up work, as are assurance signing, the query, and the UI. Principal
binding, application aggregation, and recovery from rollback of the entire
Host store are outside this minimal profile.
