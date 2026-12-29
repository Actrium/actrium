# 06. 运行时与 Front–Service 协议

## 1. 运行时总览

```mermaid
flowchart TB
    subgraph Shell["Actrium Shell（受信）"]
        TRM["Tab Runtime Manager"]
        PR["Verified Package Cache"]
        PM["Permission Manager"]
        RM["Realm & Identity Manager"]
        SM["Service Manager"]
    end

    subgraph Front["每个 resident app Tab 一个 Front Actr"]
        NW["Actrium 原生 Front Host"]
        RH["Keel Host"]
        CB["Capability Broker"]
        RG["Keel JS Guest Workload（不受信）"]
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

### 1.1 包选择与运行实例

部署配置从 Profile 选择包引用，为各 Actr 提供独立身份、状态和启动参数；读取清单不自动执行全部包。
每包先验签并检查平台/Host/ABI；注册成功不等于业务 Ready。主 Service 仍限 owner 注册。
包选择不替代部署授权或业务依赖，也不自动迁移身份、停止进程或删除数据。

## 2. Front Actr

### 2.1 原生 Front Host 与 Keel Guest Workload

Actrium 构建、签名和发布原生 Front Host。Front Host 为每个 resident app Tab 创建一个 Front Actr，
并负责注册、身份、连接、会话、Keel Engine 和 Host capability。Publisher 的已验证 Front 包提供
`keel.guest/1` Workload。

Actr credential 证明 Actr key、ActrId、Actr 类型与 issuer claims。验证对端实际运行的代码还需要其他证据。
见[应用开发建议](app-development-guidance.zh.md)。

### 2.2 Front Actr 类型

Front 的 Actr 类型由已验证的 Front 包声明。Team Notes 的 Front 使用以下类型。

```text
notes.example/team-notes-front@1.4.2
```

Attach 时，Service 按已接受的 `packages[front_package].type` 校验对端 Front 类型。Actr Host 提供以下字段。

- 已接受的 Realm 选择中的 Service Actr 类型和归档 digest；
- 已验证 Front 清单中 Guest 入口文件的 digest；
- Front Host API；
- Keel API；
- protocol fingerprint；
- local tab session nonce。

这些字段统一由 Actrium Host 根据已接受的 Realm 选择、已验证的 Front 归档和本地会话状态构造。
Service 将它们作为客户端声明用于兼容性协商。

两个 Host 各自从已验证的包读取内容匹配的 RPC Proto，并统一用 Service 导出的文件名（含 `.proto` 扩展名）作为
`ProtoFile.name`，调用 `Fingerprint::calculate_service_semantic_fingerprint`。Proto 必须在单文件中定义
所有引用的消息和枚举类型，并且不含 `import`。

算法通过 `proto_fingerprint::Spec` 取得每个文件的语义指纹，按 `name` 排序，
将 `name:semantic-fingerprint` 条目用 LF 连接，末尾不加 LF。
对该字符串的 UTF-8 字节计算 SHA-256，以小写十六进制编码并加上 `service_semantic:` 前缀。
此处选定的 Product v1 契约只有一个输入条目。
见[指纹实现](../../../crates/actr-service-compat/src/fingerprint.rs)。

平台提供可选的远端证明：受管 Realm 可以把平台 app attestation、发行签名或企业设备证明纳入 credential，供需要的 Service 验证。

### 2.3 Front 生命周期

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

任意阶段 → Failed
```

必须保证：

- Guest 只在 Attach 和 contract 成功后加载；
- capability 在 Guest 执行前完成；
- close/crash 先撤销 session capability，再销毁 Engine；
- background `pause` 不等于 Service detach；
- 内存回收后的 Front 可以从 Realm 链接和 Service 状态重建。

## 3. Keel v1 基线

### 3.1 只开放 JS Guest

v1 正式 Marketplace：

- Front 包使用 `workload.profile = "keel.guest/1"` 和 `workload.keel.runtime = "js"`。
- bundle 是自包含 CommonJS；
- 仅允许 React、JSX runtime、Keel Guest SDK 和 Actrium 声明的 `host:*` capability；
- 禁止任意 npm/runtime require；
- 禁止 eval、非字面动态 import 和未声明 capability；
- 构建分析必须 `fail-on-violation`；
- 安装时再次静态检查，不能信任 Publisher 自报。

Keel Native WASM Guest 暂不开放，因为其当前公共构建、UI、事件、pause/destroy 和可终止执行能力尚未达到不受信发布要求。

### 3.2 固定 QuickJS

v1 不允许 Keel 自动选择 JSC/Hermes/QuickJS：

- 固定 QuickJS Native；
- 必须实现并启用 interrupt handler 硬超时；
- 必须把 per-Guest heap limit 真正传入每个 QuickJS runtime；
- 每个 Tab 使用独立 runtime/context；
- 每个 Guest 在 Actr Host 可中止的专用执行线程/worker 上运行，UI 只接收经过 schema 和配额检查的 render ops；
- 销毁时清理 timer、callback、listener 和 remote ref；
- JS 引擎变化视为安全基线变更，需要版本和测试。

固定 QuickJS 是为了让安全语义跨平台一致，不代表 QuickJS 是 OS 进程隔离。

以上是发布门槛，不是对 Actrium 当前内置 Keel 副本的既成能力。若所集成版本忽略 timeout、写死内存上限、无法报告 heap 使用量，或只能在不可中止的 Shell/UI 主线程执行 Guest，则正式第三方 Guest 不得上线。

### 3.3 隔离口径

v1 可承诺：

- same-process language sandbox；
- capability isolation；
- heap/time/render-op quota；
- Guest JS crash isolation；
- 不提供默认 filesystem/socket/global native module。

v1 不宣称：

- 浏览器 renderer 级独立进程；
- 内核边界；
- QuickJS/C++ 引擎内存安全漏洞无法影响 Actr Host；
- Guest 卡死永远不会影响同进程调度。

高风险 Publisher 的长期目标是：

- macOS XPC/helper process；
- Windows AppContainer/helper process；
- Android isolatedProcess；
- iOS 可行范围内的独立 extension/helper 或更强 WASM runtime；
- 可由 Actr Host 强制 terminate 的 worker。

## 4. Actrium Component Registry

Actrium 不能直接把通用 Keel `DefaultComponents` 全量暴露给不受信 Guest。

每个组件必须有：

- 名称白名单；
- props schema；
- 文本、数组、层级和 render-op 限制；
- URI/asset policy；
- event schema；
- RemoteRef 方法白名单；
- 平台差异声明；
- accessibility 要求。

特别规则：

- `Image` 默认只接受 package asset id；
- 远端 Image 走显式 `host:net` capability 和域名 allowlist；
- Guest 不得自带任意 HTTP headers；
- `WebView` 不进入默认 Actrium Component Registry；
- 外链、Modal、StatusBar、文件选择和系统分享必须通过显式 capability；
- v1 默认禁用通用字符串 RemoteRef，仅开放类型化方法。

## 5. Capability 模型

### 5.1 前台稳定接口

短期基于 Keel 的 `KeelContractShape`：

- version；
- host modules；
- rpc；
- named events；
- input/output/event schema；
- binary field marker；
- capability manifest。

它不是 WIT，不应在 v1 文档或 API 中误称 WIT。

为了兼容未来 JS/WASM Guest，稳定语义只采用：

```text
request/response RPC
fire-and-forget tell
named event
```

不把跨边界函数 subscription、任意 callback 或通用 RemoteRef 作为长期公共协议。

### 5.2 Service capability

Guest 获得的唯一 Actr 入口：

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

Actr Host 在内部固定 target 为当前 Service ActrId。Guest 不可传 target ActrId。

### 5.3 其他 Front capability

示例：

- `host:assets`
- `host:clipboard`
- `host:notifications`
- `host:camera`
- `host:microphone`
- `host:location`
- `host:external-link`
- `host:file-import`
- `host:file-export`
- `host:file-storage` 按已验证的存储来源隔离持久化文件。使用 `createFileStorage({save, get, remove}, {read, openPreview, release})` 绑定文件存储和导入接口。保存异步字节流后保留 `fileId`，重启后可通过 `get` 恢复。每个来源上限 1 GiB，含未完成的写入，单文件上限 256 MiB。`release` 释放访问引用，`remove` 删除文件。导出到用户指定位置需要 `host:file-export.save`。Host 将分片追加到私有临时文件，完成后通过目录重命名将原件与元信息一同发布到当前来源的持久化目录。两者均存放在 KV 数据库之外。预览和系统导出复用 Native 文件引用。
- macOS 和 Windows 上分别声明 `host:fs.write` 和 `host:fs.edit`。用 `write({ name, content })` 新建 UTF-8 文件，用 `write({ fileId, content })` 整体重写。用 `edit({ fileId, oldString, newString, replaceAll? })` 精确替换，默认要求唯一匹配，可显式替换全部。编辑后返回最新元数据和替换次数。使用私有副本时，先通过 `storage.save({ name: file.name, type: file.type, data: file.stream() })` 导入，编辑时使用返回的持久化文件 ID。修改后通过 `storage.get(fileId)` 重新获取文件，再读取或导出。私有副本修改前后仍受单文件 256 MiB 限制，操作超时仍为 5 秒。Host 按 256 KiB 分块处理已有文件，校验通过后原子替换。操作序列化后最多 360,000 个 UTF-8 字节，完整 IPC 消息最多 512 KiB。大量引号、反斜杠或换行符经 JSON 转义后可能先触及外层限制。请求过大时可分次修改。
- 在 macOS 和 Windows 上修改原文件时，声明 `host:file-import.pick`、所需的 `host:fs` 方法和单独的用户授权 `host:file-reference.write`。直接把 `pick({ source: 'files', reference: true })` 返回的有效引用 ID 传给 `edit` 或 `write`，原文件和编辑结果不受私有存储配额限制，单次指令和 IPC 消息的大小限制仍然有效。Host 按 256 KiB 分块处理 UTF-8 文本，在同一卷上暂存完整结果，需要足够的可用磁盘空间。每次编辑的超时为 10 分钟，包含排队时间。Host 在处理过程中检查时限，在替换原文件前再次核对时限、授权和文件身份。保存后用返回的完整元数据重新构造 Keel `File`，保留原 `fileId`，使用新的大小和 `version`。直接分块读取时也需传入保存后返回的版本号。即使文件大小相同，读取旧版本也会失败。如果保存成功但重新打开失败，Host 会注销该 ID，请重新选择文件，避免重复执行编辑。释放引用、关闭或重载标签页后引用失效。文件被外部修改后需重新选择。照片和副本预览引用不能用于修改原文件。
- 如需在桌面端重启后继续使用用户选择的原文件，除文件选择器外还需声明 `host:file-storage.get` 和 `host:file-storage.remove`。调用 `pick({ source: 'files', reference: true, persist: true })`，仅当返回的元数据包含 `persistent: true` 时才将 `fileId` 保存在本机。重启后，同一应用可通过存储模块的 `get({ fileId, reference: true })` 恢复访问，读取时使用新返回的版本号。恢复失败时请用户重新选择。释放当前句柄不会撤销持久授权。调用 `remove({ fileId, reference: true })` 可撤销授权，原文件会保留。不要导出授权，也不要通过文件名恢复访问。
- macOS 和 Windows 调试版和正式版均可内嵌预览最大 16 MiB 的文本文件，适用于原文件引用和私有副本。超过 1 MiB 时，按页显示可选择的原文，分页保留完整 UTF-8 字符，复制按钮只复制当前页。超过 16 MiB 可用外部应用打开。预览上限不影响分块读取和编辑。
- `host:share`
- `host:net`（例外能力，默认关闭）

每个调用必须经过：

1. Contract schema；
2. Manifest requested；
3. Permission grant；
4. session scope；
5. platform policy；
6. rate/resource limit；
7. audit policy。

## 6. Service

### 6.1 主 façade

Service：

- 是 Front 唯一业务入口；
- 验证 Attach session；
- 持有 Workspace；
- 将 Guest 意图转成业务命令；
- 负责幂等、授权、审计和并发；
- 可以调用或管理 Realm 内的其他 Actr。

前台简化不限制后台拓扑：

```text
Front
  → Service
      ├── Index Actr
      ├── Sync Actr
      ├── Media Actr
      └── Worker Actrs
```

### 6.2 Service Host broker

第三方 Service workload 不能直接获得宿主全部能力。Broker 提供：

- Actr call/tell/discover 的声明子集；
- Workspace capability；
- outbound HTTPS allowlist；
- clock/random/logging；
- secret reference；
- database namespace；
- resource limits；
- lifecycle snapshot/restore。

Service workload 的依赖和网络能力必须在 package manifest 中声明。

### 6.3 同 Realm 要求

Realm 对应一个应用实例，因此 Front 与 Service 天然在同一 Realm；Service 编排的其他 Actr 也在该 Realm 内：

- Front 在 Attach 前取得该实例的 Realm membership（通常经 Realm 邀请加入）；
- 连接 ACL 决定 Front type 能否连接 Service type；
- 类型发现只在本 Realm（本实例的 Actr）内进行，Front 也按包的 Actr 类型找到 Service；
- 跨实例（跨 Realm）调用由 Service 后台处理：Service 的宿主按目标 Realm 的加入策略在该 Realm 取得客户端身份；Front 不直接联邦，v1 没有 federation。

这显著缩小信任和错误面。

### 6.4 Native workload 两种形态

```text
NativeCdylib / InProcess
  → 与 Host 同地址空间
  → 第三方节点不得为 CONTROLLED

NativeCapsule / OutOfProcess
  → 每 Actr 独立受限进程
  → OS sandbox + brokered typed IPC
  → 出口闭合时可按 policy 度量
```

Native Capsule 进程不得拥有原始 Actr transport、socket、Workspace path 或 credential；Actr Host 代表它完成 Actr call、HTTP 和 Workspace 操作。Sandbox 必须在第三方指令执行前生效，并禁止任意动态库、子进程、ptrace 和共享可写内存。详细平台条件见[隐私标记与汇聚协议](13-privacy-state-and-aggregation.md)。

## 7. Front–Service 系统协议

业务 proto 之外，Actrium 定义稳定系统协议：

```text
actrium.session.v1.Attach
actrium.session.v1.Resume
actrium.session.v1.Detach
actrium.session.v1.Heartbeat
actrium.session.v1.Takeover
actrium.session.v1.GetStatus
```

`ActrAssurance`、无根图和 `ApplicationAssurance` 使用 `actrium.privacy.v1.*` 系统协议，见 [13](13-privacy-state-and-aggregation.md)。语义以 [docs/security](../../architecture/security/actrium/README.zh.md) 为准。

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

Guest 不接触 Actr credential、challenge key 或原始 session secret。每个完成 Attach 的 Front 都获得各自独立的 `sessionId`、`leaseEpoch`、能力上限与仅存于 Host 的 `sessionSecret`。

## 8. Attach 校验

Service 按顺序检查：

1. 发送方来自双向认证 `VerifiedChannel` 的 Actr 通道证书与已验证对端身份（`actr_public_key`、`policy_digest`、`actr_state_digest`、`runtime_instance_id`）——绝不信任信令上报的 `source_type`；
2. caller ActrId 与已验证 credential claim；
3. 来自已验证通道的 Front Actr type；若 policy 要求可信 runtime，再验证独立的 platform/runtime attestation；
4. challenge/nonce 防重放；
5. target Service ActrId；
6. 客户端声明的 Service Actr 类型是否与已接受的 Realm 选择一致；
7. 用于兼容性协商的 Service 包 digest 与 Front Guest digest。验证远端代码需要独立证据。
8. protocol fingerprint；
9. 应用权限：Front credential 中的成员 id、Realm 客户端 key id 与角色（owner/editor/viewer），以及 Workspace 范围；
10. Service 的 attachment policy（默认为 `concurrent`，或由 Service 显式声明 `exclusive`）与 `requestedLease`（传 `UNSPECIFIED` 时跟随 Service 策略；显式冲突时以 `PERMISSION_DENIED` fail-closed 拒绝）；
11. 当前 lease 占用状态（`exclusive` 下已占用时返回 `SESSION_OCCUPIED`，除非经授权 `Takeover`）或并发活跃会话配额（`concurrent` 达到上限时返回 `RATE_LIMITED`）；
12. 调用方要求的策略、当前 `ActrStateDigest` / AA 与 nonce；
13. 资源和速率限制。

任何身份或 digest mismatch 都是 hard fail，不进入「兼容模式」。

Host API 或协议版本可以在双方声明的范围内协商；协商结果必须固定到 session。

## 9. Session lease

v1 在同一套双向认证通道与逐消息 HMAC 会话协议之上定义两种租约模式：

- **`concurrent`（v1 默认）**：允许多个获授权的 Front 实例（跨设备、多成员或本机多 Tab / 刷新平滑交接）同时与同一 Service 持有各自独立、短期可续约的会话租约。每个 Front 会话拥有独立的 `session_id`、`session_secret`、`lease_epoch`、通道绑定和按角色裁剪的 `session_capability_ceiling`。`Heartbeat`、`Resume` 与 `Detach` 只作用于当前会话，不影响其他并发会话；禁用 `Takeover`（调用返回 `TAKEOVER_DENIED`）；活跃/宽限期会话总数受 Service 配额约束（超限返回 `RATE_LIMITED`）。由于唯一的 Service Actr 仍是底层 Workspace `exclusive-writer` 绑定的唯一持有者，多 Front 并发 Attach 不会破坏存储单写者语义。
- **`exclusive`（Service 显式声明）**：仅保留给业务状态要求单操作台/单活交互 Front 的 Service。已有活跃或宽限期租约时，第二个 `Attach` 返回 `SESSION_OCCUPIED`；接管必须走需要独立权限与冲突策略批准的 `Takeover`，成功后原子失效旧会话、旧 epoch 与旧通道绑定。

两种模式共用的规则：

- Attach 成功后创建短期可续约 lease；
- Heartbeat 只续会话，不续 Actr 身份；
- 会话不超过 Front credential 的有效期：Front 在新认证通道代次续期 credential 后，在 lease 续约或 Resume 时出示新通道，Service 据此重读角色，否则在旧 credential 到期时结束会话；
- 瞬时断线进入有界 grace period；
- `Detach` 仅主动释放该会话租约，不停止 Service；
- Front crash 后 lease 到期自动回收；
- lease id 与 `session_secret` 只保存在 Actr Host 内存和安全 IPC，不给 Guest，也不在并发 Front 之间共享；
- 所有 Front→Service 请求、Tell、数据流分片，以及所有 Service→Front 响应（`MESSAGE_KIND_RESPONSE`），都必须携带基于该会话 `session_secret` 的 `HMAC-SHA-256` 证明，并严格绑定在该会话已验证的通道代次上；
- 已过期、已 Detach 或已被替换的 session / epoch 的消息一律拒绝。

## 10. 消息路由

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

Actr Host 必须附加不可由 Guest 覆盖的 metadata：

- session id 与 lease epoch；
- 已验证的 channel id；
- principal/client id 的最小化 claim；
- program digest；
- request/trace id；
- 签发时间戳与 deadline；
- idempotency key（适用时）；
- 逐消息 `HMAC-SHA-256(session_secret)` 证明（Service 入站校验请求证明，并在同一已验证通道代次上以 `MESSAGE_KIND_RESPONSE` 为回包签名）。


## 11. 生命周期协议

### 11.1 Front background

- Keel `pause`；
- 暂停非关键 named events；
- 保持或降低 session heartbeat；
- 不销毁 Service；
- OS 回收时进入 Detach。

### 11.2 Front resume

- 恢复 Actr transport；
- 如 lease 仍有效，`Resume`；
- 否则重新 `Attach`；
- Keel `resume`；
- 发送 `lifecycle.foreground` named event；
- Guest 重新拉取必要状态。

### 11.3 Service restart

- 使用同一 ActrId 和长期 key；
- 恢复 Workspace binding 与实例 store；
- 恢复前不接受业务 RPC；
- 原 session 默认失效，Front 重新 Attach；
- 不改变 URI。

## 12. 资源配额

### 12.1 Front Guest

至少限制：

- JS heap；
- 单次执行 wall time；
- 每秒 callback/timer；
- render batch op；
- 组件树深度和节点数；
- 文本、图片和二进制 payload；
- RPC 并发、速率和 deadline；
- 日志速率；
- 本地 Guest storage。

### 12.2 Service workload

至少限制：

- WASM memory/table；
- fuel/epoch timeout；
- mailbox 长度；
- RPC 并发；
- data stream 数量和带宽；
- Workspace I/O；
- outbound network；
- actr discovery/call；
- snapshot 大小；
- 日志。

超限要有稳定错误码，并区分单次调用失败、Guest 终止、Service 降级和实例停止。

## 13. Crash 与隔离

产品目标：

- Guest 语法/运行错误只终止该 Tab Guest；
- Guest timeout/heap 超限销毁该 Keel Engine；
- Front Actr 失败不改变 Service ActrId；
- Service workload 失败不损坏其他实例 store；
- 同类型多个 Service 使用不同 instance data directory；
- 一个 Tab 的 callback、timer、RemoteRef 和 capability 不能泄漏到另一个 Tab；
- helper process 上线后，Guest crash 不影响 Shell。

v1 same-process 实现必须通过故障注入验证这些逻辑隔离目标，并在安全 UI 中诚实标注其不等同 OS 隔离。

## 14. 可观测性

按层记录：

- URI parse/resolve；
- package verify；
- Front Actr lifecycle；
- Keel load/pause/resume/destroy；
- capability allow/deny；
- Attach/lease；
- Actr transport（local/P2P/TURN）；
- Service lifecycle；
- Workspace I/O 错误。

默认日志不得包含：

- Workspace 内容；
- credential；
- session secret；
- 完整文件路径；
- Guest 用户输入；
- 信令认证票据。

ActrId 在本地诊断可显示标准形式；上传遥测前使用不可逆、按安装加盐的标识。

## 15. 取证与组图

Front Host、Service Host、Workspace broker 和 Actr transport 必须把实际数据出口事件交给取证路径：

- workload kind、digest、imports 与 runtime instance；
- Actr spawn/discover/call/stream/close；
- capability grant/revoke；
- Workspace 与外部网络 edge；
- package、credential、Actr Host key 和 policy 撤销。

Publisher workload 可以声明预期出口，但不能成为拓扑完整性的唯一来源。Actr Host 对 WASM 比较声明、imports、有效能力与实际边，按 `structureDigest` 与当前 `ActrStateDigest` 组图；新 Actr 在当前 AA 通过且 `ACTIVE` 前不得收到应用数据。Front 定位整张无根图，取各节点最弱项；展示还须 `Ready`。

结论变化必须传到 Shell 和 session guard。绿 / 黄 / 红与挂起必须联动 capability 和数据面，不能只是 UI 装饰。新配置只作用于新数据。
