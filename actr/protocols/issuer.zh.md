# Actr Issuer

初始草案。协议标识为 `actr-issuer/1`。Issuer 为 DNS Realm 分配 ActrId，签发 Actr 凭据、短期 TURN 凭据和续期 token。

## 1. 服务发现与请求

Authority 可在 `/.well-known/actr` 的 `services` 中公布 Issuer。参见 [Authority Discovery](authority-discovery.zh.md#43-services)。

```json
{
  "rel": "identity",
  "href": "https://afp.example/issuer",
  "protocol": "actr-issuer/1"
}
```

接入 DNS Realm 时，Host 从已验签的 Realm Profile 取 `issuer.url`，去掉末尾的 `/` 后拼接下表中的路径。请求使用 HTTPS POST，
请求体为 `application/x-protobuf`。消息字段、编号和编码以 [actr.proto](../../crates/actr-protocol/proto/actr.proto) 为准，
主要消息见[第 6 节](#6-protobuf-定义)。HTTP 路径、鉴权、状态码和重试规则由本草案约定。

| 路径 | 请求 | 响应 |
| --- | --- | --- |
| `/register` | `RegisterRequest` | `RegisterResponse` |
| `/renew` | `RenewCredentialRequest` | `RenewCredentialResponse` |
| `/reissue` | `ReissueCredentialRequest` | `RegisterResponse` |

三种请求都带 `x-actr-client-proof`。它是签名 JSON 信封的无填充 base64url 编码。`op` 取路径末段，
`realm` 与请求体中的 Realm 一致，`provider_id` 取 Profile 的 `provider.id`，`body_sha256` 是原始请求体的
SHA-256 小写十六进制。信封含一次性 `nonce` 和 RFC 3339 格式的 `issued_at`、`expires_at`，有效期最长五分钟。
Host 对去掉 `signature` 的 JSON 做 JCS 规范化，再用该 Realm 已登记的客户端密钥做 Ed25519 签名。
Issuer 核对请求并验签，确认客户端密钥未撤销、成员仍有效。参见
[Realm Membership](realm-membership.zh.md#6-actor-credential-与-membership) 和 [JCS](https://www.rfc-editor.org/rfc/rfc8785.html)。

业务结果从 Protobuf `result` 读取。注册和重签的业务错误放在 HTTP `200` 的响应体里，续期错误同时用 HTTP 状态表示。
续期和重签的重试状态见第 4 节。

## 2. 注册

`RegisterRequest` 指定 `realm` 和 `actr_type`。包模式通过 `manifest_raw` 和 `publisher_signature` 提交原始清单和签名，
Issuer 核对清单签名和 Actr 类型。
`LINKED` 模式使用 Realm 成员授权。普通注册中，当前或曾被选为主 Service 的程序只允许 owner 注册。
在启用开放加入的 Realm，`OPEN_SERVICE` 允许有效成员注册 Profile 所列的精确 Service 类型，包须由受信 Publisher 签名。
参见 [Realm Membership 的注册规则](realm-membership.zh.md#6-actor-credential-与-membership)。

上游主线 `f81a7d265` 的注册和重签还要求 Actr 自身的长期 Ed25519 公钥 `actor_public_key` 及持有证明 `actor_key_proof`。重签须匹配原有 Actr 公钥，旧记录首次重签时可建立绑定。这把密钥独立于签署请求头的 Realm 客户端密钥。[主线 Protobuf](https://github.com/Actrium/actrium/blob/f81a7d2650ccbdd79ce385a179bcd8c16d10330d/crates/actr-protocol/proto/actr.proto) · [证明编码](https://github.com/Actrium/actrium/blob/f81a7d2650ccbdd79ce385a179bcd8c16d10330d/crates/actr-protocol/src/actor_key_proof.rs)

注册成功后，Issuer 分配新的 ActrId，记录所属成员和客户端密钥，并返回 `RegisterOk`，其中包含 ActrId、
Actr 凭据、TURN 凭据、`renewal_token` 和到期时间。

## 3. 续期与重签

- **续期。** `/renew` 提交原 `actr_id` 和该 Actr 的 32 字节 `renewal_token`，请求由当前绑定的客户端密钥签名。
  token 长度错误返回 `400`，无效或过期返回 `401`。成功后沿用 ActrId，换发 Actr 和 TURN 凭据。续期 token 进入轮换窗口时换发，
  Host 按响应保存 token 和到期时间。后继 token 生成后五分钟内，用仍未过期的旧 token 续期会拿到同一个后继。
- **重签。** `/reissue` 提交原 `actr_id`、注册材料和 `renewal_proof`。证明是 Issuer 为该 Actr 签发且尚未消耗的
  续期 token 原始字节。只要绑定记录仍在，token 到期后 30 天内仍可作证明。该成员可用名下任一有效客户端密钥签请求。
  注册材料中的 Realm 和 Actr 类型须与原身份一致。重签保留 ActrId，改绑到签名密钥，消耗证明并换发续期 token。
  证明无效或已被消耗时，`ErrorResponse.code` 为 `422`。若在提交时发现并发请求已消耗证明，返回 HTTP `422`。

## 4. 续期与重签重试

每次新操作生成一个 `attempt_id`，值为 UUID 的 16 个原始字节。请求超时、响应丢失或收到 `425` 时，
重试沿用同一个 `attempt_id` 和逐字节相同的 Protobuf 请求体，每次用新的 `nonce` 重签 `x-actr-client-proof`。

| 结果 | 客户端处理 |
| --- | --- |
| 已完成且请求体相同 | 服务端返回首次保存的状态和响应体。返回成功结果前会复查 Actr 绑定和撤销状态。 |
| HTTP `425` | 同一次操作仍在处理，按 `Retry-After` 指定的秒数等待，再重试。 |
| HTTP `409` | 同一个 `attempt_id` 已用于不同请求体。核对原请求，新操作用新 ID。 |
| HTTP `410` | 已保存的结果过期。确认手头可用的凭据后，用新 `attempt_id` 发起操作。 |

续期 token、重签后的密钥绑定和对应响应一起提交。成功响应保留到 Actr 凭据和续期 token 中较早的到期时间，
已保存的失败结果保留五分钟。

## 5. 凭据校验与撤销

Issuer 用 Realm 当前 `active` 的 Ed25519 密钥签发 `AIdCredential`。签名覆盖 `claims` 中 `IdentityClaims` 的
Protobuf 原始字节。验证方按请求的 Realm 和 `key_id` 从已接受的 Realm Profile 的 `issuer.keys` 选公钥验签。
`issuer`、`realm` 和 `actor_id` 中的 Realm 须一致，ActrId 须与请求身份一致，`provider` 须匹配 Profile 的 `provider.id`。
同时检查 `protocol_version = 1`、`audience = actr.signaling` 和 `expires_at`。`retired` 公钥仍可验证未到期凭据，
已接受的 Profile 移除公钥后拒绝其签发的凭据。
参见 [Realm issuer key](realm-profile.zh.md#61-realm-issuer-key) 和 [Ed25519](https://www.rfc-editor.org/rfc/rfc8032.html)。

AFP 还须检查 Actr 当前的密钥绑定和撤销状态。撤销客户端密钥或移除成员后，Issuer 拒绝受影响 Actr 的续期，
Signaling 断开现有连接并拒绝重连，TURN 拒绝新分配并释放已有分配。成员仍在 Realm 时，可用自己的另一把有效密钥重签。
ActrId 本身已被撤销时，Issuer 拒绝续期和重签。Issuer 在提交续期或重签前再次检查这些状态。
AFP 之外的对端用已接受的 Profile 验签，客户端密钥撤销后，旧凭据在对端到期失效。参见 [Realm Membership 的撤销规则](realm-membership.zh.md#6-actor-credential-与-membership)。

## 6. Protobuf 定义

以下摘录保留仓库中 proto2 声明的字段名、类型和编号。客户端使用完整的 `actr.proto` 编解码，其中也定义了 `ServiceSpec` 与 `Acl`。

### 6.1 注册、续期和重签

```proto
syntax = "proto2";

package actr;

import "google/protobuf/timestamp.proto";

enum RegisterAuthMode {
  REGISTER_AUTH_MODE_UNSPECIFIED = 0;
  REGISTER_AUTH_MODE_PACKAGE = 1;
  REGISTER_AUTH_MODE_LINKED = 2;
  REGISTER_AUTH_MODE_OPEN_SERVICE = 3;
}

message RegisterRequest {
  required ActrType actr_type = 1;
  required string realm = 2;
  optional ServiceSpec service_spec = 3;
  optional Acl acl = 4;
  optional string service = 5;
  optional string ws_address = 6;
  optional bytes manifest_raw = 10;
  optional bytes publisher_signature = 11;
  optional string target = 13;
  optional RegisterAuthMode auth_mode = 14;
  reserved 12;
  reserved "psk_token";
  reserved 15, 16, 17;
  reserved "publisher_auth_signature", "publisher_auth_signed_at", "publisher_auth_nonce";
  optional bytes signing_public_key = 18;
  optional bytes actor_public_key = 19;
  optional bytes actor_key_proof = 20;
}

message RegisterResponse {
  message RegisterOk {
    required ActrId        actr_id                          = 1;
    required AIdCredential credential                       = 2;
    required TurnCredential turn_credential                 = 3;
    optional google.protobuf.Timestamp credential_expires_at = 4;
    required uint32        signaling_heartbeat_interval_secs = 5;
    required bytes         signing_pubkey                   = 6;
    required uint32        signing_key_id                   = 7;
    optional bytes         renewal_token                    = 12;
    optional google.protobuf.Timestamp renewal_token_expires_at = 13;
    reserved 10, 11;
    reserved "psk", "psk_expires_at";
  }
  oneof result {
    RegisterOk success = 1;
    ErrorResponse error = 2;
  }
}

message RenewCredentialRequest {
  required ActrId actr_id = 1;
  required bytes renewal_token = 2;
  required bytes attempt_id = 3;
}

message RenewCredentialResponse {
  oneof result {
    RegisterResponse.RegisterOk success = 1;
    ErrorResponse error = 2;
  }
}

message ReissueCredentialRequest {
  required ActrId actr_id = 1;
  required RegisterRequest registration = 2;
  optional bytes renewal_proof = 3;
  required bytes attempt_id = 4;
}

message ErrorResponse {
  required uint32 code = 1;
  required string message = 2;
}
```

### 6.2 Actr 身份与凭据

```proto
message ActrType {
  required string publisher = 1;
  required string name = 2;
  required string version = 3;
}

message ActrId {
  required string realm = 1;
  required uint64 serial_number = 2;
  reserved 3;
  reserved "type";
}

enum MemberRole {
  MEMBER_ROLE_UNSPECIFIED = 0;
  MEMBER_ROLE_OWNER = 1;
  MEMBER_ROLE_EDITOR = 2;
  MEMBER_ROLE_VIEWER = 3;
}

message IdentityClaims {
  required string   realm      = 1;
  required string   actor_id   = 2;
  required uint64   expires_at = 3;
  required uint32   protocol_version = 4;
  required string   issuer     = 5;
  required string   provider   = 6;
  required string   audience   = 7;
  required ActrType actor_type = 8;
  required string   member     = 9;
  required string   client_key = 10;
  required MemberRole role     = 11;
  optional bool     development = 12;
  optional bytes    actor_public_key = 13;
}

message AIdCredential {
  required uint32 key_id    = 1;
  required bytes  claims    = 2;
  required bytes  signature = 3;
}

message TurnCredential {
  required string username   = 1;
  required string password   = 2;
  required uint64 expires_at = 3;
  required uint32 protocol_version = 4;
  reserved 5;
  reserved "realm_id";
  required string provider   = 6;
  required string audience   = 7;
  required string realm      = 8;
}
```
