---
name: actr-net-triage
description: Deterministic 7-stage network onboarding and connectivity triage for Actrium (Front / Service / loran-server). Fetches redacted diagnostic bundles from VictoriaTraces & VictoriaLogs or local Unix CLI logs, computes facts.json via scripts, and renders evidence-backed verdict cards.
---

# actr-net-triage

把 Actrium「连不上 / 超时 / 鉴权失败」排查变成**可重复、可核对的确定性判定**。

> **核心原则：能算出来的事实，绝不让模型去猜。**  
> 本 skill **只解释脚本产出的 `facts.json`**，不重算数值、不编造行号、不修改运行环境。

## 何时使用（以及与 `debug-actr` 的边界）

- **使用本 skill**：排查连接建立、入组、凭据、信令、WebRTC/Relay 握手、包挂载（`attach`）或 RPC 连通性问题，需要按七关顺序定位首败关并产出带证据行号的判定卡/报告。
- **使用 `debug-actr`**：通用 VictoriaLogs/VictoriaTraces 自由 LogsQL 检索或非网络接入类线上排查。
- 端点地址一律通过环境变量或命令行参数传入（`VICTORIA_TRACES_URL` / `VICTORIA_LOGS_URL` 或 `--vt-url` / `--vl-url`），**不硬编码任何公网 IP 或密钥**。

## 标准流程

### 路径 A：联网模式（从 VictoriaTraces + VictoriaLogs 拉取三方数据）

1. 拉取并脱敏为标准诊断包：
   ```bash
   python3 .claude/skills/actr-net-triage/scripts/fetch_victoria.py \
     --vt-url "${VICTORIA_TRACES_URL}" \
     --vl-url "${VICTORIA_LOGS_URL}" \
     --since 30m \
     --out /tmp/actr-triage-bundle
   ```
   - 已知 `trace_id` 时使用 `--trace-id <tid>`；
   - 跨节点/无 `trace_id` 阶段可组合 `--since 30m --realm <realm> --actr-id <id> --peer <peer>`，一次性拉取 Front / Service / `loran-server` 三方遥测。

2. 运行确定性计算生成 `facts.json` 与判定卡：
   ```bash
   python3 .claude/skills/actr-net-triage/scripts/render_facts.py \
     /tmp/actr-triage-bundle \
     --card \
     --markdown /tmp/actr-triage-bundle/report.md
   ```

### 路径 B：离线模式（本地 Unix CLI 日志兜底）

1. 收集本地日志与脱敏配置摘要：
   ```bash
   bash .claude/skills/actr-net-triage/scripts/collect_local.sh \
     --out /tmp/actr-triage-local \
     --log service=/path/to/service.log \
     --log caller=/path/to/caller.log \
     --config /path/to/actr.toml
   ```
   （若为 detached 进程，可直接传 `--hyper-dir <dir>` 自动收集 `logs/actr-*.log`；可选 `--zip` 生成可分享归档包。）

2. 运行同一套计算脚本：
   ```bash
   python3 .claude/skills/actr-net-triage/scripts/render_facts.py \
     /tmp/actr-triage-local \
     --card
   ```

## 输出格式（判定卡）

阅读 `facts.json` 和 `rules/stages.md` 后，按以下结构向用户输出（不要更改脚本算出的数值与行号）：

```text
结论    <直接引用 facts.json 中 verdict.verdict，必要时用一句话补充业务含义>
依据    <原样列出 verdict.evidence 中的 spans.ndjson:<line> / logs.ndjson:<line>>
下一步  <结合 rules/stages.md 给出 1–2 条可执行排查或对照动作>
置信度  <high / low；若 mode=text_only_degraded 必须注明「组件级降级」>
深链    <若 facts.json.deep_links 存在，附 VictoriaTraces / VictoriaLogs 深链>
```

## 护栏（必须遵守）

1. **禁止手算或篡改数值**：耗时、计数、覆盖率、首败关必须全部来自 `facts.json`。
2. **禁止无证据断言**：每条结论必须能指回 `spans.ndjson:<line>` 或 `logs.ndjson:<line>`；找不到证据就输出 **「无法判定」** 并说明缺失的采集项。
3. **禁止越权降级**：当 `mode == "text_only_degraded"` 时，只能给组件级事实并标低置信度，**不得写成完整七关级结论**。
4. **禁止将超时误判为对端离线**：只有信令明确返回 `target-unavailable` 且前四关正常时，才可判对端离线。
5. **只读护栏**：本 skill 只做采集与只读分析，**不自动修改配置、不重启服务、不改动集群资源**。
