# Actrium 网络接入七关判定规则

与 `docs/product/actrium-v1/07-realm-network-and-identity.zh.md` §7.1–7.3、`15-network-developer-tools.zh.html` 和 `16-network-tracing-and-log-analysis.zh.html` 严格保持一致。

## 1. 七关顺序与埋点映射

| 序号 | 关名 | 含义 | 主要 Span / 日志信号 |
|---|---|---|---|
| 1 | `resolve` | 包验签与发布者信任链解析 | `hyper.verify_package`、`hyper.load_package`、`.actr package verified` |
| 2 | `enroll` | 设备加入 Realm / 客户端密钥就绪 | `actr.enroll`、`app.join`、`realm_client_key` |
| 3 | `credential` | 向 Issuer 注册、签发或续期凭据 | `auth.bootstrap_credential`、`auth.issuer_request`、`auth.issuer_renew`、`credential.reacquire`、`POST /issuer/register` |
| 4 | `signaling` | 连接信令 WebSocket、身份验签与路由发现 | `signaling.connect`、`signaling.register`、`signaling.route_candidates`、`signaling.handle_envelope`、`GET /signaling/ws` |
| 5 | `handshake` | WebRTC ICE/DTLS 建连或 Relay 身份认证与握手 | `webrtc.connect`、`webrtc.operation`、`relay.discover`、`relay.connect`、`auth.relay_identity`、`POST /issuer/relay-identity`、`GET /relay/ws` |
| 6 | `attach` | Workload 挂载、包摘要与角色/ACL 校验 | `hyper.attach`、`hyper.attach_front`、`hyper.attach_oci`、`hyper.finish_attach` |
| 7 | `data` | 数据面通道就绪与 RPC 收发 | `RuntimeContext.call_raw`、`ActrNode.mailbox_receive`、`RpcReliable`、`response send succeeded` |

## 2. 判定规则表（对照 `classify.py`）

| 观测模式 | 判定类别 (`category`) | 结论 | 建议下一步 |
|---|---|---|---|
| `resolve` 出现 `Untrusted` / 验签失败 | `resolve_untrusted` | 域名未受信 / 验签失败 | 检查 `[[trust]]` 公钥与发布者信任链 |
| `enroll` 失败或缺少客户端 key | `enroll_missing_key` | 设备未加入 Realm | 执行 `actr app join` 并检查 `realm_client_key` |
| `credential` 返回 `Revoked`（可结合 `loran-server` 佐证） | `credential_revoked` | key 被吊销 / 成员被移除 | 联系 Realm 管理员重新邀请 |
| `credential` 返回 `Expired` | `credential_expired` | 凭据过期 | 触发凭据续期或重新注册 |
| `signaling` 无响应 / TLS 失败 | `signaling_unreachable` | 信令端点不可达 | 排查网络、DNS 与 TLS 证书链 |
| `signaling` 返回 `401`/`403` | `signaling_auth_rejected` | 身份未被信令接受 | 联合 `loran-server` 鉴权日志回查凭据与 membership |
| `handshake` 超时且无 `network_path` | `handshake_direct_timeout` | 直连建连失败 | 强制中继对照（临时设 `[webrtc] force_relay = true` 或启用 Loran Relay） |
| 数据面成功且 `network_path=Relayed` | `healthy_relayed` | 中继路径可用（直连可能受阻） | 若预期直连，交网络管理员查 UDP / NAT / STUN |
| `attach` digest 不符 | `attach_digest_mismatch` | 包版本/摘要不一致 | 核对 App Profile 包选择与本地 `.actr` SHA-256 |
| `attach` 角色或 ACL 被拒 | `attach_role_denied` | 权限不足 | 联系 Realm Owner 核查角色与 `[[acl.rules]]` |
| 前四关正常且信令明确返回 `target-unavailable` | `peer_offline` | 对端离线（FR-NET-011） | 确认目标 Service 在线状态（**仅超时无回执不得直接判离线**） |
| 采集不完整 / 覆盖率 < 50% / 缺关键阶段 | `inconclusive` | **无法判定** | 开启 OTLP 或扩大时间窗拉取三方完整数据 |

## 3. 降级口径

- 当诊断包中 **没有 `spans.ndjson`**（离线纯文本日志，M1/M2 模式）时，`facts.json` 会标记：
  - `mode = "text_only_degraded"`
  - `scope = "component_level"`
  - `verdict.degraded = true`，`verdict.confidence = "low"`
- 在降级模式下，禁止把结论写成完整的七关级判定，必须在判定卡中明确注明「组件级降级」与缺失视角（如缺少 Service 对端或 `loran-server` 遥测）。
