# 06. Runtime and the Front–Service protocol

## 1. Runtime overview

```mermaid
flowchart TB
    subgraph Shell["Actrium Shell (trusted)"]
        TRM["Tab Runtime Manager"]
        PR["Verified Package Cache"]
        PM["Permission Manager"]
        RM["Realm & Identity Manager"]
        SM["Service Manager"]
    end

    subgraph Front["One Front Actr per resident app Tab"]
        NW["Actrium Native Front Host"]
        RH["Keel Host"]
        CB["Capability Broker"]
        RG["Keel JS Guest Workload (untrusted)"]
        NW --> RH
        RH --> RG
        NW --> CB
    end

    subgraph Service["Service"]
        SW["Signed WASM Service Workload"]
        SB["Service Host Broker"]
        WS["Workspace Capability"]
        SW --> SB
        SB --> WS
    end

    TRM --> Front
    PR --> RG
    PM --> CB
    RM --> NW
    SM --> Service
    CB -->|"Typed Service capability"| SW
```

### 1.1 Package selection and runtime instances

Deployment configuration selects references and supplies separate Actr identities,
state and startup parameters; catalog reads do not execute every archive. Verify
each package and its platform/Host/ABI before execution. Registration is not business
Ready. Only the owner registers the primary Service. Selection replaces neither
deployment authorization nor business dependencies, and does not migrate identities,
stop processes or delete data.

## 2. Front Actr

### 2.1 Native Front Host and Keel Guest Workload

Actrium builds, signs, and ships the native Front Host. It creates one Front Actr per resident app
Tab and provides registration, identity, connections, session management, the Keel Engine, and Host
capabilities. The Publisher's verified Front package supplies the `keel.guest/1` Workload.

An Actr credential proves the Actr key, ActrId, Actr type, and issuer claims. Verifying the code
running at the other end requires additional evidence. See
[application development guidance](app-development-guidance.md).

### 2.2 Front Actr type

The verified Front package declares the Front's Actr type. The Team Notes Front uses this type.

```text
notes.example/team-notes-front@1.4.2
```

During Attach, the Service checks the peer Front type against `packages[front_package].type` in its accepted selection.
The Actr Host supplies these values during Attach.

- the Service Actr type and archive digest from the accepted Realm selection;
- the Guest entry's digest from the verified Front manifest;
- the Front Host API;
- the Keel API;
- the protocol fingerprint;
- a local tab session nonce.

The Actrium Host alone constructs these values from the accepted Realm selection, the verified
Front archive and local session state.
The Service treats them as client declarations for compatibility negotiation.

Each Host reads the matching RPC Proto from its own verified archive. Both use the basename of the
Service's exported Proto, including `.proto`, as `ProtoFile.name` for
`Fingerprint::calculate_service_semantic_fingerprint`. The Proto must resolve all referenced
messages and enums without imports.

The algorithm obtains each file's semantic fingerprint from `proto_fingerprint::Spec`,
sorts files by `name`, and joins the `name:semantic-fingerprint` entries with LF, without a trailing LF.
It hashes the UTF-8 bytes of that string with SHA-256 and prefixes the lowercase hexadecimal result
with `service_semantic:`. For the selected Product v1 contract, the input contains one entry.
See the [fingerprint implementation](../../../crates/actr-service-compat/src/fingerprint.rs).

The platform provides optional remote attestation: a managed Realm can fold platform app attestation, distribution signatures, or enterprise device attestation into the credential, for a Service that needs it to verify.

### 2.3 Front lifecycle

```text
Allocated
  → ActrStarting
  → ServiceAttaching
  → ContractNegotiating
  → GuestLoading
  → Running
  ↔ Suspended
  → Detaching
  → Destroyed

Any stage → Failed
```

The following must hold:

- the Guest loads only after Attach and the contract succeed;
- capabilities are set up before the Guest executes;
- on close/crash, session capabilities are revoked first, then the Engine is destroyed;
- a background `pause` is not the same as a Service detach;
- a Front reclaimed from memory can be rebuilt from the Realm link and the Service state.

## 3. Keel v1 baseline

### 3.1 JS Guest only

For the v1 official Marketplace:

- the Front package uses `workload.profile = "keel.guest/1"` and `workload.keel.runtime = "js"`.
- the bundle is self-contained CommonJS;
- only React, the JSX runtime, the Keel Guest SDK, and `host:*` capabilities declared by Actrium are allowed;
- arbitrary npm/runtime `require` is prohibited;
- `eval`, non-literal dynamic `import`, and undeclared capabilities are prohibited;
- build analysis must `fail-on-violation`;
- static checks run again at install time; a Publisher's self-report cannot be trusted.

The Keel Native WASM Guest is not yet open, because its current public build, UI, events, pause/destroy, and terminable-execution capabilities do not yet meet the requirements for untrusted publishing.

### 3.2 Fixed QuickJS

v1 does not let Keel auto-select among JSC/Hermes/QuickJS:

- QuickJS Native is fixed;
- an interrupt-handler hard timeout must be implemented and enabled;
- the per-Guest heap limit must actually be passed into every QuickJS runtime;
- each Tab uses an independent runtime/context;
- each Guest runs on a dedicated execution thread/worker that the Actr Host can abort; the UI only receives render ops that have passed schema and quota checks;
- timers, callbacks, listeners and remote refs are cleaned up on destruction;
- a JS engine change counts as a security-baseline change and requires a version bump and tests.

Fixing QuickJS is meant to make the security semantics consistent across platforms; it does not mean QuickJS provides OS process isolation.

The above is a publishing bar, not an established capability of Actrium's currently bundled Keel copy. If the integrated version ignores the timeout, hardcodes the memory limit, cannot report heap usage, or can only execute the Guest on a non-abortable Shell/UI main thread, then official third-party Guests must not ship.

### 3.3 Isolation claims

v1 can promise:

- same-process language sandbox;
- capability isolation;
- heap/time/render-op quotas;
- Guest JS crash isolation;
- no default filesystem/socket/global native module.

v1 does not claim:

- browser-renderer-level process isolation;
- a kernel boundary;
- that QuickJS/C++ engine memory-safety bugs cannot affect the Actr Host;
- that a Guest hang can never affect same-process scheduling.

The long-term goal for high-risk Publishers is:

- a macOS XPC/helper process;
- a Windows AppContainer/helper process;
- an Android isolatedProcess;
- an independent extension/helper on iOS to the extent feasible, or a stronger WASM runtime;
- a worker the Actr Host can force-terminate.

## 4. Actrium Component Registry

Actrium cannot directly expose the whole of Keel's generic `DefaultComponents` to an untrusted Guest.

Every component must have:

- a name allowlist;
- a props schema;
- text, array, depth and render-op limits;
- a URI/asset policy;
- an event schema;
- a RemoteRef method allowlist;
- a platform-difference declaration;
- accessibility requirements.

Special rules:

- `Image` by default only accepts a package asset id;
- a remote `Image` goes through an explicit `host:net` capability and a domain allowlist;
- the Guest may not attach arbitrary HTTP headers;
- `WebView` is not in the default Actrium Component Registry;
- external links, Modal, StatusBar, file selection, and system sharing must go through an explicit capability;
- v1 disables the generic string RemoteRef by default and only opens typed methods.

## 5. Capability model

### 5.1 The front end's stable interface

In the near term, based on Keel's `KeelContractShape`:

- version;
- host modules;
- rpc;
- named events;
- input/output/event schema;
- a binary field marker;
- the capability manifest.

It is not WIT and must not be mislabeled as WIT in v1 documentation or the API.

To remain compatible with future JS/WASM Guests, the stable semantics use only:

```text
request/response RPC
fire-and-forget tell
named event
```

Cross-boundary function subscription, arbitrary callbacks, and a generic RemoteRef are not treated as a long-term public protocol.

### 5.2 Service capability

The only Actr entry point the Guest gets:

```typescript
interface Service {
  call<Route extends CallRoute>(
    route: Route,
    input: InputOf<Route>
  ): Promise<OutputOf<Route>>;

  tell<Route extends TellRoute>(
    route: Route,
    input: InputOf<Route>
  ): Promise<void>;

  on<Event extends EventName>(
    event: Event,
    handler: (payload: EventPayload<Event>) => void
  ): Unsubscribe;
}
```

Internally, the Actr Host fixes the target to the current Service's ActrId. The Guest cannot pass a target ActrId.

### 5.3 Other Front capabilities

Examples:

- `host:assets`
- `host:clipboard`
- `host:notifications`
- `host:camera`
- `host:microphone`
- `host:location`
- `host:external-link`
- `host:file-import`
- `host:file-export`
- `host:file-storage` provides persistent files scoped to the verified storage origin. Use `createFileStorage({save, get, remove}, {read, openPreview, release})` with file-storage and file-import bindings. Save an async byte stream and retain the returned `fileId` for later calls to `get`. The Host counts pending and completed bytes toward 1 GiB per origin with a 256 MiB limit per file. Releasing a preview keeps the file. Only `remove` deletes it. Export to a user-selected destination requires `host:file-export.save`. The Host appends chunks to a private temporary file and atomically publishes the completed file and its metadata under the verified origin. Both live on disk outside the KV database. Native previews and system exports share a file reference.
- On macOS and Windows, declare `host:fs.write` and `host:fs.edit` separately. Call `write({ name, content })` to create a private UTF-8 file or `write({ fileId, content })` to replace a stored file. Call `edit({ fileId, oldString, newString, replaceAll? })` for an exact, unique match or explicitly replace all matches. Edits return updated metadata and a replacement count. For private copies, import the selected file with `storage.save({ name: file.name, type: file.type, data: file.stream() })` and use the returned storage ID. After a change, reopen with `storage.get(fileId)` to read or export the updated file. Private files retain the 256 MiB limit before and after editing and a five-second operation timeout. The Host processes existing files in 256 KiB chunks and publishes the result atomically after validation. The serialized operation must fit within 360,000 UTF-8 bytes and the complete IPC message within 512 KiB. JSON escaping can make quotes, backslashes or newlines hit the outer limit first. Use smaller edits when a request is too large.
- To edit an original on macOS or Windows, declare `host:file-import.pick`, the required `host:fs` methods and the separate user grant `host:file-reference.write`. Use a live `pick({ source: 'files', reference: true })` ID directly with `edit` or `write`. Private storage quotas do not apply to the input or result. The operation and IPC payload limits still apply. The Host processes UTF-8 text in 256 KiB chunks and needs space on the same volume for the staged result. Each edit has a ten-minute deadline including queue time. The Host checks the deadline during processing and rechecks it alongside access and file identity before replacing the original. Construct a fresh Keel `File` with the complete returned metadata, including the same `fileId`, updated size and new `version`. Direct chunk reads must pass this version after saving. Reads from an older version fail even if the size is unchanged. If saving succeeds but reopening fails, the Host invalidates the ID. Select the file again without replaying the edit. The reference expires on release, tab close or reload. Re-select a file that has changed externally. Photos and private preview handles cannot be used to edit originals.
- To keep a user-selected original across desktop restarts, declare `host:file-storage.get` and `host:file-storage.remove` alongside the picker. Request `pick({ source: 'files', reference: true, persist: true })`. Only save a returned `fileId` locally if the metadata includes `persistent: true`. Use `get({ fileId, reference: true })` on the storage module to reopen it under the same local application identity. Use the returned version for reads. A failed restore requires reselection. Releasing a live handle leaves the durable grant intact. Call `remove({ fileId, reference: true })` to forget the grant without deleting the original. Never export grants or use a filename to restore access.
- On macOS and Windows, Debug and Release builds preview text files up to 16 MiB for both live references and stored copies. Files over 1 MiB show selectable source text one page at a time. Page boundaries preserve UTF-8 characters. Copy acts on the visible page. Larger files can open in an external viewer. The preview limit does not affect streaming reads or edits.
- `host:share`
- `host:net` (an exceptional capability, off by default)

Every call must go through:

1. the contract schema;
2. what the manifest requested;
3. the permission grant;
4. session scope;
5. platform policy;
6. rate/resource limits;
7. audit policy.

## 6. Service

### 6.1 The main facade

The Service:

- is the Front's only business entry point;
- validates the Attach session;
- holds the Workspace;
- turns Guest intents into business commands;
- is responsible for idempotency, authorization, audit and concurrency;
- can call or manage other Actrs in the Realm.

Simplifying the front end does not constrain the back-end topology:

```text
Front
  → Service
      ├── Index Actr
      ├── Sync Actr
      ├── Media Actr
      └── Worker Actrs
```

### 6.2 Service Host broker

A third-party Service workload cannot directly obtain all of the host's capabilities. The Broker provides:

- a declared subset of Actr call/tell/discover;
- the Workspace capability;
- an outbound HTTPS allowlist;
- clock/random/logging;
- a secret reference;
- a database namespace;
- resource limits;
- lifecycle snapshot/restore.

A Service workload's dependencies and network capabilities must be declared in the package manifest.

### 6.3 Same-Realm requirement

A Realm corresponds to one application instance, so the Front and the Service are naturally in the same Realm; the other Actrs the Service orchestrates are also in that Realm:

- the Front obtains that instance's Realm membership before Attach (usually by joining through a Realm invitation);
- the connection ACL decides whether a Front type may connect to a Service type;
- type discovery happens only within this Realm (this instance's Actrs); the Front also finds the Service by the package's Actr type;
- cross-instance (cross-Realm) calls are handled by the Service's back end: the Service's host obtains a client identity in the target Realm according to that Realm's join policy; the Front never federates directly, and v1 has no federation.

This significantly narrows the trust and error surface.

### 6.4 Two forms of Native workload

```text
NativeCdylib / InProcess
  → shares an address space with the Host
  → a third-party node must not be CONTROLLED

NativeCapsule / OutOfProcess
  → an independent restricted process per Actr
  → OS sandbox + brokered typed IPC
  → egress can be measured against policy once closed
```

A Native Capsule process must not hold the raw Actr transport, sockets, a Workspace path, or credentials; the Actr Host performs Actr calls, HTTP and Workspace operations on its behalf. The sandbox must take effect before any third-party instruction executes, and must forbid arbitrary dynamic libraries, subprocesses, ptrace, and shared writable memory. See [Privacy Marks and Aggregation Protocol](13-privacy-state-and-aggregation.md) for detailed platform conditions.

## 7. Front–Service system protocol

Besides the business proto, Actrium defines a stable system protocol:

```text
actrium.session.v1.Attach
actrium.session.v1.Resume
actrium.session.v1.Detach
actrium.session.v1.Heartbeat
actrium.session.v1.Takeover
actrium.session.v1.GetStatus
```

`ActrAssurance`, the unrooted graph, and `ApplicationAssurance` use the `actrium.privacy.v1.*` system protocol; see [13](13-privacy-state-and-aggregation.md). The semantics are governed by [docs/security](../../architecture/security/actrium/README.zh.md).

### 7.1 AttachRequest

```json
{
  "frontActrId": "<ActrId>",
  "serviceActrId": "<ActrId>",
  "program": {
    "publisher": "notes.example",
    "name": "team-notes",
    "version": "1.4.2",
    "packageDigest": "sha256:...",
    "guestDigest": "sha256:..."
  },
  "runtime": {
    "actriumVersion": "1.0.0",
    "frontHostApi": "1.0",
    "keelApi": "1.0"
  },
  "protocolFingerprint": "service_semantic:...",
  "tabSessionNonce": "<random>",
  "requestedLease": "concurrent",
  "challengeResponse": "<signed-proof>"
}
```

### 7.2 AttachResponse

```json
{
  "sessionId": "<opaque>",
  "lease": {
    "mode": "concurrent",
    "expiresAt": "2026-07-29T12:30:00Z",
    "heartbeatIntervalMs": 15000
  },
  "service": {
    "actrId": "<ActrId>",
    "program": "notes.example/team-notes@1.4.2",
    "packageDigest": "sha256:...",
    "protocolFingerprint": "service_semantic:..."
  },
  "workspace": {
    "displayName": "Team Notes",
    "mode": "read-write"
  },
  "effectiveCapabilities": ["host:service.call", "host:clipboard.writeText"],
  "privacy": {
    "actrStateDigest": "…",
    "applicationStateDigest": "…",
    "assuranceDigest": "sha256:...",
    "expiresAt": "2026-07-29T12:01:15Z"
  },
  "serviceChallenge": "<signed-proof>"
}
```

The Guest never touches the Actr credential, challenge key, or raw session secret. Each attached Front receives an independent `sessionId`, `leaseEpoch`, capability ceiling, and Host-only `sessionSecret`.

## 8. Attach verification

The Service checks, in order:

1. the sender's Actr channel certificate and verified peer identity (`actr_public_key`, `policy_digest`, `actr_state_digest`, `runtime_instance_id`) from the mutually authenticated `VerifiedChannel` — Signaling-claimed `source_type` is never trusted;
2. the caller ActrId against the verified credential claim;
3. the Front Actr type from the verified channel; if policy requires a trusted runtime, it also verifies a separate platform/runtime attestation;
4. the challenge/nonce, against replay;
5. the target Service ActrId;
6. the Service Actr type declared by the client against its accepted Realm selection;
7. the Service package digest and Front Guest digest as compatibility declarations. Verifying the remote code requires separate evidence.
8. the protocol fingerprint;
9. Application permissions: the member id, Realm client key id and role (owner/editor/viewer) in the Front credential, plus the Workspace scope;
10. the Service attachment policy (`concurrent` by default, or `exclusive` when explicitly configured by the Service) against `requestedLease` (`UNSPECIFIED` defers to the Service policy; an explicit mismatch fails closed with `PERMISSION_DENIED`);
11. the current lease occupancy (`SESSION_OCCUPIED` unless replaced by an authorized `Takeover` under `exclusive`) or active-session quota (`RATE_LIMITED` when `concurrent` capacity is reached);
12. the caller-required policy, the current `ActrStateDigest` / AA, and the nonce;
13. resource and rate limits.

Any identity or digest mismatch is a hard fail; it never falls into a "compatibility mode".

The Host API or protocol version may be negotiated within the range both sides declare; the negotiated result must be pinned to the session.

## 9. Session lease

v1 defines two attachment lease modes over the same mutually authenticated channel and per-message HMAC protocol:

- **`concurrent` (v1 default)**: multiple authorized Front instances (across devices, members, or Tabs/handoffs) hold concurrent, independent short-lived renewable leases to the same Service. Each Front session has its own `session_id`, `session_secret`, `lease_epoch`, channel binding, and role-bounded `session_capability_ceiling`. `Heartbeat`, `Resume`, and `Detach` operate on that session alone without disturbing sibling sessions. `Takeover` is disabled (`TAKEOVER_DENIED`), and total active/grace sessions are bounded by the Service's active-session quota (`RATE_LIMITED`). Because the single Service Actr remains the sole holder of the Workspace `exclusive-writer` binding, multi-Front concurrency does not create multi-writer storage access.
- **`exclusive` (explicit Service opt-in)**: retained for stateful or single-operator Services that require at most one active interactive Front lease at a time. A second `Attach` while an active or grace-period lease exists returns `SESSION_OCCUPIED`; replacing it requires an authorized `Takeover` with conflict-policy approval, which atomically invalidates the old session, epoch, and channel binding.

Rules shared by both modes:

- a short-lived, renewable lease is created after Attach succeeds;
- a Heartbeat only renews the session, not the Actr identity;
- a session never outlives the Front credential: after renewing its credential on a new verified channel generation, the Front presents the new channel when renewing/resuming the lease and the Service reads the role again; otherwise the session ends when the old credential expires;
- a transient disconnect enters a bounded grace period;
- `Detach` releases that session's lease actively without stopping the Service;
- the lease expires after a Front crash;
- the lease id and `session_secret` are kept only in Actr Host memory and secure IPC, never given to the Guest or shared across concurrent Fronts;
- every Front-to-Service request, tell, and stream chunk, as well as every Service-to-Front response (`MESSAGE_KIND_RESPONSE`), must be authenticated by a per-session `HMAC-SHA-256(session_secret)` proof and pinned to the session's verified channel generation;
- messages from an expired, detached, or replaced session/epoch must be rejected.

## 10. Message routing

```text
Guest call
  → Keel contract validation
  → Front capability broker
  → attach session validation
  → fixed Dest::Peer(service_actr_id)
  → Actr RPC route
  → Service session guard
  → business handler
  → response schema validation
  → Guest
```

The Actr Host must attach metadata the Guest cannot override:

- the session id and lease epoch;
- the verified channel id;
- a minimized principal/client id claim;
- the program digest;
- a request/trace id;
- an issuance timestamp and deadline;
- an idempotency key (where applicable);
- the per-message `HMAC-SHA-256(session_secret)` proof (verified by the Service on ingress and signed again with `MESSAGE_KIND_RESPONSE` on the outbound response along the same verified channel generation).

## 11. Lifecycle protocol

### 11.1 Front background

- Keel `pause`;
- non-critical named events are paused;
- the session heartbeat is kept or slowed;
- the Service is not destroyed;
- it enters Detach when the OS reclaims it.

### 11.2 Front resume

- the Actr transport is restored;
- if the lease is still valid, `Resume`;
- otherwise, `Attach` again;
- Keel `resume`;
- a `lifecycle.foreground` named event is sent;
- the Guest re-fetches the state it needs.

### 11.3 Service restart

- it uses the same ActrId and long-term key;
- it restores the Workspace binding and the instance store;
- it accepts no business RPC before it has restored;
- the original session is invalidated by default, and the Front re-Attaches;
- the URI does not change.

## 12. Resource quotas

### 12.1 Front Guest

At minimum, limit:

- JS heap;
- wall time per execution;
- callbacks/timers per second;
- render batch ops;
- component-tree depth and node count;
- text, image and binary payloads;
- RPC concurrency, rate and deadline;
- log rate;
- local Guest storage.

### 12.2 Service workload

At minimum, limit:

- WASM memory/table;
- fuel/epoch timeout;
- mailbox length;
- RPC concurrency;
- data stream count and bandwidth;
- Workspace I/O;
- outbound network;
- actr discovery/call;
- snapshot size;
- logging.

Exceeding a limit must produce a stable error code, distinguishing a single call failure, a Guest termination, a Service degradation, and an instance stop.

## 13. Crash and isolation

Product goals:

- a Guest syntax/runtime error only terminates that Tab's Guest;
- a Guest timeout/heap overrun destroys that Keel Engine;
- a Front Actr failure does not change the Service ActrId;
- a Service workload failure does not corrupt other instances' stores;
- multiple Services of the same type use different instance data directories;
- one Tab's callbacks, timers, RemoteRefs and capabilities must not leak into another Tab;
- once the helper process ships, a Guest crash does not affect the Shell.

The v1 same-process implementation must validate these logical-isolation goals through fault injection, and must honestly label in the security UI that this is not equivalent to OS isolation.

## 14. Observability

Log by layer:

- URI parse/resolve;
- package verify;
- Front Actr lifecycle;
- Keel load/pause/resume/destroy;
- capability allow/deny;
- Attach/lease;
- Actr transport (local/P2P/TURN);
- Service lifecycle;
- Workspace I/O errors.

Default logs must not contain:

- Workspace content;
- credentials;
- session secrets;
- full file paths;
- Guest user input;
- the signaling authentication ticket.

An ActrId may be shown in its standard form for local diagnostics; before uploading telemetry, use an irreversible identifier salted per installation.

## 15. Forensics and graph assembly

The Front Host, Service Host, Workspace broker, and Actr transport must hand actual data-egress events to the forensic path:

- workload kind, digest, imports, and the runtime instance;
- Actr spawn/discover/call/stream/close;
- capability grant/revoke;
- the Workspace and external-network edge;
- package, credential, Actr Host key, and policy revocation.

A Publisher workload may declare its expected egress, but that cannot be the sole source of topology integrity. The Actr Host compares WASM's declarations, imports, effective capabilities and actual edges, and assembles the graph by `structureDigest` and the current `ActrStateDigest`; a new Actr must not receive application data until the current AA passes and it is `ACTIVE`. The Front locates the whole unrooted graph and takes the weakest link across nodes; display also requires `Ready`.

A change in the conclusion must propagate to the Shell and the session guard. Green/yellow/red and suspension must drive capabilities and the data plane; they cannot be mere UI decoration. A new configuration applies only to new data.
