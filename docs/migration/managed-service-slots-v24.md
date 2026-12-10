# Managed Service authorization slots (schema 24)

Invite-only managed applications may select multiple **distinct** Prepared
Services without enabling Open membership or sharing an Owner device.

## Consumer contract

The authenticated `GET /admin/api/capabilities` response advertises the root
boolean `managed_application_invite_only_multi_service`. Consumers must require
`true`; neither a version string nor ordinary managed-deployment support is a
substitute. It is false unless Realm writes, local app management and hosted ASP
are all available.

`POST /admin/api/apps/{app_id}/managed-service-client` accepts the existing
`profile_sequence`, `actor_type`, `package_digest`, `manifest_digest` and
`public_key` fields, plus optional `package_ref`. Missing `package_ref` means
**primary_package only**, not “find any matching type.” AFP supplies the selected
reference explicitly. Enrollment validates the accepted active invite-only
Profile, exact sequence, non-Front reference, fixed archive digest and type.
The authenticated management caller supplies the manifest digest; registration
subsequently verifies the signed manifest and its exact enrolled digest.

Each `(Realm, package_ref)` has its own restricted Viewer key. A key cannot be
shared across slots or Apps (including a rotated-out/revoked key). Rotating one
slot revokes only its previous client key and Actrs, keeping the other slots,
ordinary members, invitations and initial-Owner recovery flow unchanged.
Retries of unchanged enrollment preserve the long-term Actr key and identity.
A changed package/digest/manifest requires a fresh client key. A later Profile
sequence may retain an unchanged slot; removed/rebound slots cannot register or
renew, and a revoked key is never reactivated by retrying enrollment.

`DELETE` on the same endpoint accepts `{ "package_ref": "worker", "key_id":
"..." }`. Reference omission again means primary only. The key precondition
rejects delayed revocations after rotation. Revocation keeps historical rows and
is allowed for cleanup even when the App is inactive.

Registration and subsequent managed ACL writes may target only the enrolled
Service type. Sources must be same-Realm **signed direct neighbors** (either
endpoint declares the dependency), not transitive dependencies or every Service
selected by the App. The Front has no implicit internal access. Stored managed
ACLs are rechecked against the current accepted Profile and key/member status.
Duplicate selected Actr types are rejected rather than ambiguously granting
slot-scoped authority to a type-wide ACL. Same-type replicas remain out of scope.

## Upgrade and failure handling

Startup transactionally rebuilds only `managed_service_client`, replacing
schema 23's `UNIQUE(realm)` with a package reference uniqueness constraint.
Existing client/member keys, Actr serials, long-term Actr keys, managed request
receipts, ordinary identities and their foreign keys are not rewritten.
Revoked keys, removed members and disabled/retired Apps remain inactive.
Repeated startup is idempotent. Additional nullable `asp_application_plan`
columns used by independent deployment/network changes are not reconstructed.

Legacy authorization can only represent the primary Service. Preflight verifies
its selected non-Front type, fixed digest, client key ID/public key, restricted
Viewer/member isolation and issued-identity bindings. A package digest pin must
agree with the selection; without a pin, the accepted Profile must still have
exactly the enrollment sequence. Missing/ambiguous/rebound or otherwise
unverifiable legacy bindings fail preflight/startup and leave schema/data
unchanged. This is deliberately not an automatic “best match” migration.

Back up the database before upgrading. On a preflight error, repair the
verifiable Profile/binding from trusted records or explicitly revoke and remove
the stale authorization before retrying. Do not remove a binding without first
revoking its key/identities. Do not manually advance `user_version`. Schema 24
is not readable by the old schema-23 binary; rollback requires restoring the
pre-upgrade database with the old binary.

No external Authority migration, same-type replicas, new public listeners,
network endpoint overrides, SSH/deployment or live workload validation is
provided by this change. Existing placement, DAG, outbox, restart, cancellation
and retirement mechanisms are retained; unit/integration coverage is not a
claim of a production multi-node deployment.
