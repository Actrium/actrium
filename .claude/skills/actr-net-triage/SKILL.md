---
name: actr-net-triage
description: Deterministic 7-stage network onboarding and connectivity triage for Actrium (Front / Service / loran-server). Fetches redacted diagnostic bundles from VictoriaTraces & VictoriaLogs or local Unix CLI logs, computes facts.json via scripts, and renders evidence-backed verdict cards.
---

# actr-net-triage

Turn Actrium connectivity failures ("cannot connect", timeouts, auth rejections) into **repeatable, evidence-backed verdicts**.

> **Core rule: Never let a model guess facts that scripts can compute deterministically.**  
> This skill only explains `facts.json` produced by its scripts. It never recomputes numbers, never invents line references, and never mutates runtime or cluster state.

## When to Use (and Boundary with `debug-actr`)

- **Use `actr-net-triage`**: Diagnosing onboarding, enrollment, credential bootstrap, signaling, WebRTC/Relay handshake, workload attach, or RPC connectivity along the 7-stage sequence, producing a structured verdict card with evidence line references.
- **Use `debug-actr`**: Free-form LogsQL exploration in VictoriaLogs/VictoriaTraces or non-network debugging.
- Always supply backend URLs via environment variables or CLI flags (`VICTORIA_TRACES_URL` / `VICTORIA_LOGS_URL` or `--vt-url` / `--vl-url`). Never hardcode public IPs or secrets.

## Workflow

### Path A: Online Mode (Fetch Tri-Party Data from VictoriaTraces + VictoriaLogs)

1. Fetch and redact into a standard diagnostic bundle:
   ```bash
   python3 .claude/skills/actr-net-triage/scripts/fetch_victoria.py \
     --vt-url "${VICTORIA_TRACES_URL}" \
     --vl-url "${VICTORIA_LOGS_URL}" \
     --since 30m \
     --out /tmp/actr-triage-bundle
   ```
   - Use `--trace-id <tid>` when a specific trace ID is known.
   - For multi-hop or pre-traceparent stages, combine `--since 30m --realm <realm> --actr-id <id> --peer <peer>` to collect Front, Service, and `loran-server` telemetry together.

2. Compute deterministic `facts.json` and render the verdict card:
   ```bash
   python3 .claude/skills/actr-net-triage/scripts/render_facts.py \
     /tmp/actr-triage-bundle \
     --card \
     --markdown /tmp/actr-triage-bundle/report.md
   ```

### Path B: Offline Mode (Local Unix CLI Logs Fallback)

1. Collect local logs and redacted config summary:
   ```bash
   bash .claude/skills/actr-net-triage/scripts/collect_local.sh \
     --out /tmp/actr-triage-local \
     --log service=/path/to/service.log \
     --log caller=/path/to/caller.log \
     --config /path/to/actr.toml
   ```
   (For detached CLI processes, pass `--hyper-dir <dir>` to auto-collect `logs/actr-*.log`; add `--zip` to create a shareable archive.)

2. Run the same deterministic analysis pipeline:
   ```bash
   python3 .claude/skills/actr-net-triage/scripts/render_facts.py \
     /tmp/actr-triage-local \
     --card
   ```

## Output Format (Verdict Card)

After reading `facts.json` and `rules/stages.md`, present the verdict card without altering computed values or line numbers:

```text
Verdict     <verdict from facts.json>
Evidence    <exact spans.ndjson:<line> / logs.ndjson:<line> references from facts.json>
Next Step   <1-2 actionable checks or comparison captures aligned with rules/stages.md>
Confidence  <high / low; note component-level degradation when mode=text_only_degraded>
Deep Link   <VictoriaTraces / VictoriaLogs deep links if present in facts.json>
```

## Guardrails

1. **No manual recomputation**: Durations, counts, parse coverage, and `first_failed_stage` must come directly from `facts.json`.
2. **No unsupported claims**: Every claim must point to `spans.ndjson:<line>` or `logs.ndjson:<line>`. If evidence is missing, report **Inconclusive** and list the missing capture items.
3. **Honest degradation**: When `mode == "text_only_degraded"`, report component-level facts with `low` confidence; never claim a complete 7-stage verdict.
4. **No timeout-to-offline leaps**: Only classify `peer_offline` when signaling explicitly returns `target-unavailable` after stages 1-4 succeed.
5. **Read-only**: Never automatically edit configs, restart services, or mutate cluster resources.
