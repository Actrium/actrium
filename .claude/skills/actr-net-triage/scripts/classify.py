#!/usr/bin/env python3
"""Deterministic rule-based classifier implementing Doc 16 §6 (判定规则).

Pure function of `(bundle, timeline)` -> deterministic verdict dict.
"""

from __future__ import annotations

from typing import Any


def _stage_map(timeline: dict[str, Any]) -> dict[str, dict[str, Any]]:
    return {s["stage"]: s for s in timeline["stages"]}


def classify(bundle: dict[str, Any], timeline: dict[str, Any]) -> dict[str, Any]:
    smap = _stage_map(timeline)
    mode = bundle["mode"]
    coverage = float(bundle.get("parse_coverage") or 0.0)
    first_fail = timeline.get("first_failed_stage")

    # Collect top evidence refs from failed or key stages
    def refs_for(*stages: str) -> list[dict[str, str]]:
        out: list[dict[str, str]] = []
        for st in stages:
            out.extend(smap[st].get("evidence", [])[:3])
        return out

    # Low coverage or completely empty bundle -> inconclusive
    if (not bundle["spans"] and not bundle["logs"]) or (mode == "text_only_degraded" and coverage < 0.5):
        return {
            "category": "inconclusive",
            "verdict": "无法判定（采集不完整或解析覆盖率过低）",
            "confidence": "low",
            "next_step": "开启 OTLP 采集或使用 fetch_victoria.py 拉取三方（Front/Service/Loran）完整日志后重跑",
            "evidence": [],
            "degraded": mode == "text_only_degraded",
        }

    # Check explicit 12 rules from Doc 16 §6
    if first_fail == "resolve" and smap["resolve"]["error_kind"] == "Untrusted":
        return _result(
            "resolve_untrusted",
            "域名未受信 / 包验签失败（第一关 resolve）",
            mode,
            "核对 [[trust]] 公钥配置与发布者信任链，重新走信任流程",
            refs_for("resolve"),
        )

    if first_fail == "enroll":
        return _result(
            "enroll_missing_key",
            "设备尚未加入 Realm 或缺少客户端密钥（第二关 enroll）",
            mode,
            "执行 `actr app join` 完成入组并检查 `realm_client_key` 路径",
            refs_for("enroll"),
        )

    if first_fail == "credential":
        ek = smap["credential"]["error_kind"]
        if ek == "Revoked":
            return _result(
                "credential_revoked",
                "客户端密钥已被吊销或成员已被移除（第三关 credential）",
                mode,
                "联系 Realm 管理员核查成员状态并重新签发邀请",
                refs_for("credential"),
            )
        if ek == "Expired":
            return _result(
                "credential_expired",
                "凭据已过期（第三关 credential）",
                mode,
                "触发凭据续期或重新注册 Issuer 凭据",
                refs_for("credential"),
            )
        return _result(
            "credential_failed",
            "Issuer 凭据签发或校验失败（第三关 credential）",
            mode,
            "联合 loran-server Issuer 日志排查注册请求与客户端签名",
            refs_for("credential"),
        )

    if first_fail == "signaling":
        ek = smap["signaling"]["error_kind"]
        ec = smap["signaling"]["error_code"]
        if ec == "target-unavailable":
            return _result(
                "peer_offline",
                "对端离线（信令明确返回 target-unavailable，前四关正常）",
                mode,
                "确认目标 Service 节点是否在线且已注册到同一 Realm",
                refs_for("credential", "signaling"),
            )
        if ec in ("401", "403"):
            return _result(
                "signaling_auth_rejected",
                f"身份未被信令接受（第四关 signaling 返回 {ec}）",
                mode,
                "联合 loran-server 鉴权日志回查凭据、App Profile 与 membership 状态",
                refs_for("credential", "signaling"),
            )
        if ek == "RoleDenied":
            return _result(
                "signaling_acl_denied",
                "信令 ACL 拒绝转发（第四关 signaling，RoleDenied）",
                mode,
                "核对通信双方 `actr.toml` 中的 `[[acl.rules]]` 双向授权规则",
                refs_for("signaling"),
            )
        return _result(
            "signaling_unreachable",
            f"信令端点不可达或 TLS 握手失败（第四关 signaling，{ek or 'Unreachable'}）",
            mode,
            "检查网络连通性、DNS 与服务器 TLS 证书信任链",
            refs_for("signaling"),
        )

    if first_fail == "handshake":
        hs = smap["handshake"]
        if hs["error_kind"] == "Timeout" and not hs["network_path"]:
            return _result(
                "handshake_direct_timeout",
                "直连建连失败（第五关 handshake 超时，无 network_path）",
                mode,
                "使用强制中继对照复采（临时设 `[webrtc] force_relay = true` 或启用 Loran Relay），若中继成功则排查 UDP / NAT",
                refs_for("credential", "signaling", "handshake"),
            )
        return _result(
            "handshake_failed",
            f"第五关 handshake 失败（{hs['error_kind'] or 'unknown'}）",
            mode,
            "对照 Service 对端与 TURN/Relay 日志检查 ICE 候选与中继配置",
            refs_for("signaling", "handshake"),
        )

    if first_fail == "attach":
        ek = smap["attach"]["error_kind"]
        if ek == "DigestMismatch":
            return _result(
                "attach_digest_mismatch",
                "版本不一致：包 digest 不符（第六关 attach）",
                mode,
                "核对 App Profile 包选择与本地 `.actr` 包版本/SHA-256",
                refs_for("attach"),
            )
        if ek == "RoleDenied":
            return _result(
                "attach_role_denied",
                "权限不足：角色或 ACL 被拒（第六关 attach）",
                mode,
                "联系 Realm Owner 检查成员角色与 `[[acl.rules]]` 配置",
                refs_for("attach"),
            )
        return _result(
            "attach_failed",
            "第六关 attach 失败",
            mode,
            "查看 Service 对端日志确认 attach 拒绝原因",
            refs_for("attach"),
        )

    if first_fail == "data":
        return _result(
            "data_failed",
            f"第七关数据面 RPC 失败（{smap['data']['error_kind'] or 'error'}）",
            mode,
            "结合 Caller 与 Service 对端日志检查路由与业务处理超时（仅超时不得直接判对端离线）",
            refs_for("handshake", "data"),
        )

    # No failed stage: check if data succeeded or handshake succeeded via Relayed
    if smap["data"]["status"] == "ok":
        net_path = smap["handshake"]["network_path"] or smap["data"]["network_path"] or "unknown"
        if net_path == "Relayed":
            return _result(
                "healthy_relayed",
                "链路连通正常（通过 Relayed 中继路径完成数据面 RPC）",
                mode,
                "若预期直连，可进一步检查本机 UDP / NAT / STUN 配置",
                refs_for("credential", "signaling", "handshake", "data"),
                confidence="high" if mode == "spans+logs" else "low",
            )
        return _result(
            "healthy",
            f"链路连通正常（数据面 RPC 成功，network_path={net_path}）",
            mode,
            "无需修复；如需进一步分析耗时可在 VictoriaTraces 查看完整 Span 瀑布图",
            refs_for("credential", "signaling", "handshake", "data"),
            confidence="high" if mode == "spans+logs" else "low",
        )

    # Observed only partial stages without failure or data completion -> inconclusive
    observed = [s["stage"] for s in timeline["stages"] if s["status"] == "ok"]
    return {
        "category": "inconclusive",
        "verdict": f"无法判定（仅观测到阶段: {', '.join(observed) or '无'}，缺少后续阶段证据）",
        "confidence": "low",
        "next_step": "扩大查询时间窗或补采 Front / Service / loran-server 三方 OTLP 数据",
        "evidence": refs_for(*observed[:3]),
        "degraded": mode == "text_only_degraded",
    }


def _result(
    category: str,
    verdict: str,
    mode: str,
    next_step: str,
    evidence: list[dict[str, str]],
    confidence: str | None = None,
) -> dict[str, Any]:
    degraded = mode == "text_only_degraded"
    conf = confidence or ("low" if degraded else "high")
    if degraded:
        verdict = f"[组件级降级] {verdict}"
    return {
        "category": category,
        "verdict": verdict,
        "confidence": conf,
        "next_step": next_step,
        "evidence": evidence,
        "degraded": degraded,
    }
