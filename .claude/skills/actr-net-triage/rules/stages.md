# Actrium 7-Stage Network Onboarding Triage Rules

Aligned with `docs/product/actrium-v1/07-realm-network-and-identity.md` sections 7.1-7.3.

## 1. Stage Order and Instrumentation Mapping

| # | Stage | Meaning | Primary Span / Log Signals |
|---|---|---|---|
| 1 | `resolve` | Package verification and publisher trust-chain resolution | `hyper.verify_package`, `hyper.load_package`, `.actr package verified` |
| 2 | `enroll` | Device Realm join / client key enrollment | `actr.enroll`, `app.join`, `realm_client_key` |
| 3 | `credential` | Issuer registration, credential bootstrap, and renewal | `auth.bootstrap_credential`, `auth.issuer_request`, `auth.issuer_renew`, `credential.reacquire`, `POST /issuer/register` |
| 4 | `signaling` | Signaling WebSocket auth handshake and route discovery | `signaling.connect`, `signaling.register`, `signaling.route_candidates`, `signaling.handle_envelope`, `GET /signaling/ws` |
| 5 | `handshake` | WebRTC ICE/DTLS establishment or Relay identity & WS handshake | `webrtc.connect`, `webrtc.operation`, `relay.discover`, `relay.connect`, `auth.relay_identity`, `POST /issuer/relay-identity`, `GET /relay/ws` |
| 6 | `attach` | Workload attach, package digest verification, and role/ACL check | `hyper.attach`, `hyper.attach_front`, `hyper.attach_oci`, `hyper.finish_attach` |
| 7 | `data` | Data-plane channel ready and RPC request/response delivery | `RuntimeContext.call_raw`, `ActrNode.mailbox_receive`, `RpcReliable`, `response send succeeded` |

## 2. Classification Rules (`scripts/classify.py`)

| Observed Pattern | Category | Verdict | Next Step |
|---|---|---|---|
| `resolve` reports `Untrusted` / signature failure | `resolve_untrusted` | Untrusted domain or package signature verification failed | Verify `[[trust]]` public key configuration and publisher trust chain |
| `enroll` fails or client key is missing | `enroll_missing_key` | Device not enrolled in Realm | Run `actr app join` and verify `realm_client_key` |
| `credential` reports `Revoked` | `credential_revoked` | Key revoked or member removed | Contact the Realm administrator to reissue an invite |
| `credential` reports `Expired` | `credential_expired` | Credential expired | Trigger credential renewal or re-register |
| `signaling` unreachable / TLS failure | `signaling_unreachable` | Signaling endpoint unreachable | Check network reachability, DNS, and TLS certificate trust |
| `signaling` returns `401` / `403` | `signaling_auth_rejected` | Identity rejected by signaling | Correlate with `loran-server` auth logs for credential and membership state |
| `signaling` reports `RoleDenied` / ACL denied relay | `signaling_acl_denied` | Signaling ACL denied relay | Check bidirectional `[[acl.rules]]` in both peers' `actr.toml` |
| `handshake` Timeout with no `network_path` | `handshake_direct_timeout` | Direct connection failed | Re-capture with forced relay (`[webrtc] force_relay = true` or Loran Relay); if Relayed succeeds, investigate UDP/NAT |
| `data` ok with `network_path=Relayed` | `healthy_relayed` | Connectivity healthy via Relayed path | If direct P2P was expected, inspect UDP/NAT/STUN |
| `attach` digest mismatch | `attach_digest_mismatch` | Package version/digest mismatch | Verify App Profile selection against local `.actr` SHA-256 |
| `attach` role or ACL denied | `attach_role_denied` | Insufficient permissions | Contact Realm Owner to check member role and `[[acl.rules]]` |
| Stages 1-4 ok and signaling returns `target-unavailable` | `peer_offline` | Peer offline | Verify target Service node is online (**never infer peer offline from a bare timeout**) |
| Incomplete capture / parse coverage < 50% / missing stages | `inconclusive` | **Inconclusive** | Enable OTLP or expand the time window to capture tri-party telemetry |

## 3. Degradation Policy

- When a bundle has **no `spans.ndjson`** (offline plain-text logs only), `facts.json` marks:
  - `mode = "text_only_degraded"`
  - `scope = "component_level"`
  - `verdict.degraded = true`, `verdict.confidence = "low"`
- In degraded mode, never present the conclusion as a complete 7-stage verdict; explicitly report component-level degradation and missing peer/server perspectives.
