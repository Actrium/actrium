# Managed application connection overrides

`POST /admin/api/services/asp/applications` accepts an optional `connection_overrides`
object. It uses the same connection input and URL validation as general App
Profile creation. There is no unsigned managed-network configuration: Loran
signs the effective settings into the App Profile, ASP forwards those exact
signed bytes, and the existing Agent/browser Profile consumers use them.

```json
{
  "request_id": "00000000-0000-0000-0000-000000000001",
  "name": "Notes",
  "template_id": "notes",
  "service_id": "00000000-0000-0000-0000-000000000002",
  "open": false,
  "connection_overrides": {
    "issuer_url": "https://provider.example/issuer",
    "signaling_urls": ["wss://signaling.example/ws"],
    "stun_urls": [],
    "turn_urls": ["turns:turn.example:5349?transport=tcp"]
  }
}
```

## Semantics and validation

- Omitted or `null` overrides, `{}`, and omitted/`null` individual fields
  inherit the AFP's advertised defaults at creation time.
- `signaling_urls: []` also inherits. Nonempty signaling lists replace it.
- `stun_urls: []` and `turn_urls: []` explicitly clear their respective lists;
  omitting one does not clear the other.
- Issuer URLs require HTTPS, signaling URLs require WSS, and ICE URLs use the
  existing STUN/TURN URI validation. Embedded credentials, user information and
  fragments are rejected. TURN endpoints do not contain passwords; the signed
  Profile retains the existing `actr.turn` credential audience mechanism.
- Managed `issuer_url` may only equal the AFP's canonical current Issuer URL
  **exactly**. Even syntactically valid external URLs, aliases, alternate ports
  and trailing-slash variants are rejected before reserving Services or creating
  a Realm. No URL is probed to establish trust. External Authorities need a
  separate registration/renewal trust design.
- Relay is not editable. Unknown fields (including Relay fields), either inside
  the object or at the request root, are rejected rather than ignored.
- This does not relax existing outbound, package download or SSRF restrictions.
  It does not enable invite-only multi-Service authorization.

## Capability discovery

The root-admin-authenticated `GET /admin/api/capabilities` response includes
`managed_application_connection_overrides`. It is `true` only when Realm writes,
hosted ASP and managed Profile signing are available. Clients must check this
exact boolean before enabling editing; an absent/false capability means keep
inherited settings read-only and do not silently drop requested edits. Existing
`connection_defaults` remains the display/default source, not an independent
unsigned configuration write path. No capability is added to public discovery.

## Idempotency and upgrade compatibility

The normalized request is serialized into the existing persisted request
fingerprint. Missing, `null`, empty objects and empty signaling add no serialized
member, so the legacy request representation is unchanged. Explicit empty ICE
lists remain significant. Reusing a request ID with a changed real override
conflicts, while equivalent no-op forms resume the same operation. Existing
fingerprints are neither regenerated nor rewritten.

New operations persist the selected template packages and canonical endpoint
snapshot before binding/signing. Replays use these snapshots instead of looking
up an edited/deleted template or reading new AFP network defaults. The first
signed Profile bytes are saved in the same database transaction as publication;
recovery dispatches those bytes even if the Profile later advances before the
outbox has been populated. Completed dispatch bodies remain unchanged.

The `asp_application_plan` additions (`creation_endpoints`, `signed_profile`)
are nullable and added idempotently during database startup, with no schema
version bump or managed-client table rebuild. Legacy pending operations keep
old fingerprints and selection/dispatch JSON. If an old operation never captured
endpoints, its first upgraded attempt snapshots the then-current defaults before
signing. If it already published a Profile but did not snapshot bytes, its first
upgraded recovery retains the available signed Profile. Historical pre-upgrade
configuration/bytes that were never persisted cannot be reconstructed. No
existing hash or signed document is rewritten by this backfill.

This is creation-time configuration, not live network migration. Subsequent
Profile revisions continue through the existing signed-override retention rules;
Relay editing, external Authority support, new listeners/firewall changes and
production deployment are outside this change.
