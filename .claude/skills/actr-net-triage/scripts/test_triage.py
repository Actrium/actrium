#!/usr/bin/env python3
"""Unit tests for actr-net-triage deterministic scripts."""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock

import fetch_victoria

from parse_text_log import parse_files
from redact import redact_obj, redact_text
from render_facts import build_facts, format_verdict_card


def _write_ndjson(path: Path, rows: list[dict]) -> None:
    with path.open("w", encoding="utf-8") as fh:
        for r in rows:
            fh.write(json.dumps(r, ensure_ascii=False) + "\n")


class RedactTests(unittest.TestCase):
    def test_redacts_secrets_and_query_params(self) -> None:
        raw = (
            "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abc123def456 "
            "wss://localhost:8443/signaling/ws?actr_id=1&claims=secretclaims&signature=sig123&token=tok999 "
            "a=ice-pwd:supersecretpwd turn_secret=\"myturnsecret\" owner_invite=\"inv-123\""
        )
        clean, cnt = redact_text(raw)
        self.assertGreaterEqual(cnt, 6)
        for leaked in ("eyJhbGciOiJIUzI1NiJ9", "secretclaims", "sig123", "tok999", "supersecretpwd", "myturnsecret", "inv-123"):
            self.assertNotIn(leaked, clean)

    def test_redacts_nested_object_fields(self) -> None:
        obj = {"ok": "val", "nested": {"private_key": "deadbeef", "remotePwd": "xyz"}}
        clean, cnt = redact_obj(obj)
        self.assertEqual(cnt, 2)
        self.assertEqual(clean["ok"], "val")
        self.assertEqual(clean["nested"]["private_key"], "[REDACTED:FIELD]")
        self.assertEqual(clean["nested"]["remotePwd"], "[REDACTED:FIELD]")


class TriagePipelineTests(unittest.TestCase):
    def test_healthy_relayed_and_deterministic(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            b = Path(tmp)
            _write_ndjson(
                b / "spans.ndjson",
                [
                    {"_time": "2026-12-15T08:59:25Z", "trace_id": "t1", "span_id": "s1", "service": "actr-caller", "name": "auth.bootstrap_credential", "duration_ms": 50.0, "attrs": {}},
                    {"_time": "2026-12-15T08:59:25Z", "trace_id": "t2", "span_id": "s2", "service": "actr-caller", "name": "signaling.connect", "duration_ms": 40.0, "attrs": {}},
                    {"_time": "2026-12-15T08:59:25Z", "trace_id": "t3", "span_id": "s3", "service": "actr-caller", "name": "relay.connect", "duration_ms": 120.0, "attrs": {"actr.network_path": "Relayed"}},
                    {"_time": "2026-12-15T08:59:26Z", "trace_id": "t4", "span_id": "s4", "service": "actr-caller", "name": "RuntimeContext.call_raw", "duration_ms": 12.0, "attrs": {"route_key": "echo.EchoService.Echo"}},
                ],
            )
            _write_ndjson(
                b / "logs.ndjson",
                [
                    {"_time": "2026-12-15T08:59:26Z", "service": "actr-service", "level": "INFO", "scope": "actr_response_send", "trace_id": "t4", "span_id": "s4", "msg": "response send succeeded via relay gate", "attrs": {}},
                ],
            )
            f1 = build_facts(b)
            f2 = build_facts(b)
            self.assertEqual(json.dumps(f1, sort_keys=True), json.dumps(f2, sort_keys=True))
            self.assertEqual(f1["verdict"]["category"], "healthy_relayed")
            self.assertEqual(f1["verdict"]["confidence"], "high")
            self.assertIn("spans.ndjson:4", format_verdict_card(f1))

    def test_handshake_direct_timeout(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            b = Path(tmp)
            _write_ndjson(
                b / "spans.ndjson",
                [
                    {"_time": "2026-12-15T08:59:25Z", "trace_id": "t1", "span_id": "s1", "service": "actr-caller", "name": "auth.bootstrap_credential", "duration_ms": 30.0, "attrs": {}},
                    {"_time": "2026-12-15T08:59:25Z", "trace_id": "t2", "span_id": "s2", "service": "actr-caller", "name": "signaling.connect", "duration_ms": 40.0, "attrs": {}},
                    {"_time": "2026-12-15T08:59:40Z", "trace_id": "t3", "span_id": "s3", "service": "actr-caller", "name": "webrtc.connect", "duration_ms": 15000.0, "status_code": "2", "status_message": "NegotiationFailed", "attrs": {"actr.error.kind": "Timeout"}},
                ],
            )
            f = build_facts(b)
            self.assertEqual(f["first_failed_stage"], "handshake")
            self.assertEqual(f["verdict"]["category"], "handshake_direct_timeout")
            stage_statuses = {s["stage"]: s["status"] for s in f["stages"]}
            self.assertEqual(stage_statuses["attach"], "missing")
            self.assertEqual(stage_statuses["data"], "missing")

    def test_signaling_401_and_peer_offline(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            b = Path(tmp)
            _write_ndjson(
                b / "spans.ndjson",
                [
                    {"_time": "2026-12-15T08:59:25Z", "trace_id": "t1", "span_id": "s1", "service": "actr-caller", "name": "auth.bootstrap_credential", "duration_ms": 30.0, "attrs": {}},
                    {"_time": "2026-12-15T08:59:25Z", "trace_id": "t2", "span_id": "s2", "service": "actr-caller", "name": "signaling.connect", "duration_ms": 10.0, "status_code": "2", "status_message": "signaling handshake returned 401", "attrs": {}},
                ],
            )
            f = build_facts(b)
            self.assertEqual(f["verdict"]["category"], "signaling_auth_rejected")

        with tempfile.TemporaryDirectory() as tmp:
            b = Path(tmp)
            _write_ndjson(
                b / "spans.ndjson",
                [
                    {"_time": "2026-12-15T08:59:25Z", "trace_id": "t1", "span_id": "s1", "service": "actr-caller", "name": "auth.bootstrap_credential", "duration_ms": 30.0, "attrs": {}},
                    {"_time": "2026-12-15T08:59:25Z", "trace_id": "t2", "span_id": "s2", "service": "actr-caller", "name": "signaling.route_candidates", "duration_ms": 12.0, "status_code": "2", "status_message": "target-unavailable", "attrs": {}},
                ],
            )
            f = build_facts(b)
            self.assertEqual(f["verdict"]["category"], "peer_offline")

    def test_text_only_degraded_mode(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            b = Path(tmp)
            raw_log = b / "service.log"
            raw_log.write_text(
                "\x1b[2m2026-12-15T08:50:52.215539Z\x1b[0m \x1b[32mINFO\x1b[0m actr_hyper::lifecycle::node: crates/actr-hyper/src/lifecycle/node.rs:3620: Connecting to signaling\n"
                "\x1b[2m2026-12-15T08:50:52.421973Z\x1b[0m \x1b[31mERROR\x1b[0m actr_hyper::wire::webrtc::signaling: crates/actr-hyper/src/wire/webrtc/signaling.rs:2465: Connection attempt failed: signaling handshake returned 401\n",
                encoding="utf-8",
            )
            stats = parse_files([(raw_log, "service")], b / "logs.ndjson")
            self.assertEqual(stats["parse_coverage"], 1.0)
            f = build_facts(b)
            self.assertEqual(f["mode"], "text_only_degraded")
            self.assertEqual(f["scope"], "component_level")
            self.assertTrue(f["verdict"]["degraded"])
            self.assertEqual(f["verdict"]["confidence"], "low")
            self.assertEqual(f["verdict"]["category"], "signaling_auth_rejected")


class LocalArchiveRedactionTests(unittest.TestCase):
    def setUp(self) -> None:
        self.script_dir = Path(__file__).resolve().parent
        self.collect_sh = self.script_dir / "collect_local.sh"

    def test_collect_local_redacts_spans_in_zip_archive(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            log_file = root / "service.log"
            log_file.write_text(
                "2026-12-15T08:59:26.108Z INFO actr_hyper::context: "
                "wss://localhost:8443/signaling/ws?actr_id=1&claims=LOG_CLAIM_SECRET&signature=LOG_SIG_SECRET\n",
                encoding="utf-8",
            )
            config_file = root / "actr.toml"
            config_file.write_text(
                'realm = "demo@localhost"\n'
                'turn_secret = "CFG_TURN_SECRET"\n'
                'owner_invite = "CFG_INVITE_SECRET"\n'
                "\n"
                "[relay]\n"
                'token = "SYNTHETIC_TOKEN_756"\n'
                'authorization = "Bearer CFG_BEARER_SECRET"\n'
                'filter_level = "info"\n',
                encoding="utf-8",
            )
            spans_file = root / "local-spans.ndjson"
            _write_ndjson(
                spans_file,
                [
                    {
                        "_time": "2026-12-15T08:59:26Z",
                        "trace_id": "abc123",
                        "span_id": "def456",
                        "service": "actr-local-test",
                        "name": "signaling.connect",
                        "duration_ms": 12.3,
                        "attrs": {
                            "route_key": "echo.EchoService.Echo",
                            "key_id": 2,
                            "public_key": "PUBLIC_ED25519_OK",
                            "private_key": "SPAN_PRIVKEY_SECRET",
                            "signing_key": "SPAN_SIGNING_KEY_SECRET",
                            "loran_shared_key": "SPAN_LORAN_SHARED_KEY_SECRET",
                            "remotePwd": "SPAN_REMOTEPWD_SECRET",
                            "ice-pwd": "SPAN_ICE_HYPHEN_PWD_SECRET",
                            "token": "SPAN_OPAQUE_TOKEN_SECRET",
                            "authorization": "Bearer SPAN_OPAQUE_BEARER_SECRET",
                            "http.request.header.authorization": ["Basic SPAN_BASIC_AUTH_SECRET"],
                            "http.request.header.x-actr-client-proof": "SPAN_CLIENT_PROOF_SECRET",
                            "password_hash": "SPAN_PWD_HASH_SECRET",
                            "key": "SPAN_RAW_KEY_SECRET",
                            "url": "wss://localhost:8443/signaling/ws?claims=SPAN_CLAIM_SECRET&token=SPAN_TOKEN_SECRET",
                            "sdp": "a=ice-pwd:SPAN_ICEPWD_SECRET",
                            "auth": "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ0ZXN0In0.SPAN_JWT_SIG",
                        },
                    }
                ],
            )
            bundle_dir = root / "bundle"
            proc = subprocess.run(
                [
                    "bash",
                    str(self.collect_sh),
                    "--out",
                    str(bundle_dir),
                    "--log",
                    f"service={log_file}",
                    "--config",
                    str(config_file),
                    "--spans",
                    str(spans_file),
                    "--zip",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, msg=proc.stderr)
            zip_path = root / "bundle.zip"
            self.assertTrue(zip_path.exists())

            leaked_secrets = (
                "LOG_CLAIM_SECRET",
                "LOG_SIG_SECRET",
                "CFG_TURN_SECRET",
                "CFG_INVITE_SECRET",
                "SYNTHETIC_TOKEN_756",
                "CFG_BEARER_SECRET",
                "SPAN_PRIVKEY_SECRET",
                "SPAN_SIGNING_KEY_SECRET",
                "SPAN_LORAN_SHARED_KEY_SECRET",
                "SPAN_REMOTEPWD_SECRET",
                "SPAN_ICE_HYPHEN_PWD_SECRET",
                "SPAN_OPAQUE_TOKEN_SECRET",
                "SPAN_OPAQUE_BEARER_SECRET",
                "SPAN_BASIC_AUTH_SECRET",
                "SPAN_CLIENT_PROOF_SECRET",
                "SPAN_PWD_HASH_SECRET",
                "SPAN_RAW_KEY_SECRET",
                "SPAN_CLAIM_SECRET",
                "SPAN_TOKEN_SECRET",
                "SPAN_ICEPWD_SECRET",
                "SPAN_JWT_SIG",
            )
            with zipfile.ZipFile(zip_path, "r") as zf:
                names = set(zf.namelist())
                self.assertIn("bundle/spans.ndjson", names)
                self.assertIn("bundle/logs.ndjson", names)
                self.assertIn("bundle/meta.json", names)
                self.assertIn("bundle/raw/config-redacted.json", names)
                for member in names:
                    if member.endswith("/"):
                        continue
                    content = zf.read(member).decode("utf-8", errors="replace")
                    for secret in leaked_secrets:
                        self.assertNotIn(secret, content, msg=f"Secret {secret} leaked in {member}")

                redacted_cfg = json.loads(zf.read("bundle/raw/config-redacted.json").decode("utf-8"))
                self.assertEqual(redacted_cfg["realm"], "demo@localhost")
                self.assertEqual(redacted_cfg["turn_secret"], "[REDACTED:FIELD]")
                self.assertEqual(redacted_cfg["owner_invite"], "[REDACTED:FIELD]")
                self.assertEqual(redacted_cfg["relay"]["token"], "[REDACTED:FIELD]")
                self.assertEqual(redacted_cfg["relay"]["authorization"], "[REDACTED:FIELD]")
                self.assertEqual(redacted_cfg["relay"]["filter_level"], "info")

                spans_lines = [
                    json.loads(line)
                    for line in zf.read("bundle/spans.ndjson").decode("utf-8").splitlines()
                    if line.strip()
                ]
                self.assertEqual(len(spans_lines), 1)
                attrs = spans_lines[0]["attrs"]
                self.assertEqual(spans_lines[0]["trace_id"], "abc123")
                # Non-secret metadata must remain intact
                self.assertEqual(attrs["route_key"], "echo.EchoService.Echo")
                self.assertEqual(attrs["key_id"], 2)
                self.assertEqual(attrs["public_key"], "PUBLIC_ED25519_OK")
                # Structured credential & authorization fields must be redacted
                for redacted_key in (
                    "private_key",
                    "signing_key",
                    "loran_shared_key",
                    "remotePwd",
                    "ice-pwd",
                    "token",
                    "authorization",
                    "http.request.header.authorization",
                    "http.request.header.x-actr-client-proof",
                    "password_hash",
                    "key",
                ):
                    self.assertEqual(attrs[redacted_key], "[REDACTED:FIELD]", msg=redacted_key)

                meta = json.loads(zf.read("bundle/meta.json").decode("utf-8"))
                self.assertEqual(meta["counts"]["spans"], 1)
                self.assertGreaterEqual(meta["spans_stats"]["redaction_count"], 14)

    def test_collect_local_fails_safely_on_unparseable_spans(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            log_file = root / "service.log"
            log_file.write_text("2026-12-15T08:59:26Z INFO actr_hyper: ok\n", encoding="utf-8")
            bad_spans = root / "bad-spans.ndjson"
            bad_spans.write_text(
                '{"trace_id":"t1","attrs":{"private_key":"SHOULD_NOT_WRITE"}}\n'
                'not-valid-json-line\n',
                encoding="utf-8",
            )
            bundle_dir = root / "bundle"
            proc = subprocess.run(
                [
                    "bash",
                    str(self.collect_sh),
                    "--out",
                    str(bundle_dir),
                    "--log",
                    f"service={log_file}",
                    "--spans",
                    str(bad_spans),
                    "--zip",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("Unparseable JSON record", proc.stderr)
            self.assertFalse((bundle_dir / "spans.ndjson").exists())
            self.assertFalse((root / "bundle.zip").exists())

    def test_collect_local_fails_closed_on_malformed_config(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            log_file = root / "service.log"
            log_file.write_text("2026-12-15T08:59:26Z INFO actr_hyper: ok\n", encoding="utf-8")
            bad_cfg = root / "bad.toml"
            bad_cfg.write_text('token = "UNTERMINATED_SYNTHETIC_TOKEN\n', encoding="utf-8")
            bundle_dir = root / "bundle"
            proc = subprocess.run(
                [
                    "bash",
                    str(self.collect_sh),
                    "--out",
                    str(bundle_dir),
                    "--log",
                    f"service={log_file}",
                    "--config",
                    str(bad_cfg),
                    "--zip",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("Malformed TOML config", proc.stderr)
            self.assertFalse((bundle_dir / "raw" / "config-redacted.json").exists())
            self.assertFalse((root / "bundle.zip").exists())

    def test_collect_local_redacts_json_log_records_in_zip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            log_file = root / "test.log"
            log_file.write_text(
                '{"authorization":"Bearer SYNTHETIC_AUTH_756","remotePwd":"SYNTHETIC_ICE_756","event":"ok"}\n'
                '2026-12-15T08:59:26Z INFO actr_hyper: plain log authorization="Bearer SYNTHETIC_PLAIN_756"\n',
                encoding="utf-8",
            )
            bundle_dir = root / "out"
            proc = subprocess.run(
                [
                    "bash",
                    str(self.collect_sh),
                    "--out",
                    str(bundle_dir),
                    "--log",
                    str(log_file),
                    "--zip",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, msg=proc.stderr)
            zip_path = root / "out.zip"
            self.assertTrue(zip_path.exists())
            with zipfile.ZipFile(zip_path, "r") as zf:
                for member in zf.namelist():
                    if member.endswith("/"):
                        continue
                    content = zf.read(member).decode("utf-8", errors="replace")
                    for marker in ("SYNTHETIC_AUTH_756", "SYNTHETIC_ICE_756", "SYNTHETIC_PLAIN_756"):
                        self.assertNotIn(marker, content, msg=f"Marker {marker} leaked in {member}")

    def test_collect_local_preserves_occupied_dir_and_replaces_existing_zip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            occupied_dir = root / "occupied"
            (occupied_dir / "raw").mkdir(parents=True)
            notes_file = occupied_dir / "notes.txt"
            notes_file.write_text("keep my notes\n", encoding="utf-8")
            (occupied_dir / "raw" / "config-redacted.toml").write_text(
                'token = "OLD_TOKEN_756"\n', encoding="utf-8"
            )

            log_file = root / "fresh.log"
            log_file.write_text("2026-12-15T08:59:26Z INFO actr_hyper: fresh run\n", encoding="utf-8")
            cfg_file = root / "fresh.toml"
            cfg_file.write_text('realm = "fresh@localhost"\ntoken = "FRESH_TOKEN_756"\n', encoding="utf-8")

            # Must refuse occupied destination in both non-zip and --zip modes, preserving notes.txt
            for extra in ([], ["--zip"]):
                proc = subprocess.run(
                    [
                        "bash",
                        str(self.collect_sh),
                        "--out",
                        str(occupied_dir),
                        "--log",
                        str(log_file),
                        "--config",
                        str(cfg_file),
                        *extra,
                    ],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertNotEqual(proc.returncode, 0)
                self.assertIn("already exists and is not empty", proc.stderr)
                self.assertTrue(notes_file.exists())
                self.assertEqual(notes_file.read_text(encoding="utf-8"), "keep my notes\n")
                self.assertFalse((root / "occupied.zip").exists())

            # Fresh destination reusing an existing ZIP path must replace the ZIP without stale entries
            fresh_dir = root / "out"
            zip_path = root / "out.zip"
            with zipfile.ZipFile(zip_path, "w") as old_zf:
                old_zf.writestr("out/raw/stale.txt", "STALE_ZIP_TOKEN_756\n")
                old_zf.writestr("out/raw/config-redacted.toml", 'token = "OLD_TOKEN_756"\n')

            proc = subprocess.run(
                [
                    "bash",
                    str(self.collect_sh),
                    "--out",
                    str(fresh_dir),
                    "--log",
                    str(log_file),
                    "--config",
                    str(cfg_file),
                    "--zip",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, msg=proc.stderr)
            with zipfile.ZipFile(zip_path, "r") as zf:
                names = set(zf.namelist())
                self.assertNotIn("out/raw/config-redacted.toml", names)
                self.assertNotIn("out/raw/stale.txt", names)
                self.assertIn("out/raw/config-redacted.json", names)
                for member in names:
                    if member.endswith("/"):
                        continue
                    content = zf.read(member).decode("utf-8", errors="replace")
                    for marker in ("OLD_TOKEN_756", "STALE_ZIP_TOKEN_756", "FRESH_TOKEN_756"):
                        self.assertNotIn(marker, content, msg=f"Marker {marker} leaked in {member}")

    def test_collect_local_redacts_multiline_pem_blocks_in_zip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            log_file = root / "test.log"
            log_file.write_text(
                "2026-12-15T08:59:26Z INFO actr_hyper: key dump follows\n"
                "-----BEGIN PRIVATE KEY-----\n"
                "SYNTHETIC_PEM_756\n"
                "-----END PRIVATE KEY-----\n",
                encoding="utf-8",
            )
            bundle_dir = root / "out"
            proc = subprocess.run(
                [
                    "bash",
                    str(self.collect_sh),
                    "--out",
                    str(bundle_dir),
                    "--log",
                    str(log_file),
                    "--zip",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, msg=proc.stderr)
            zip_path = root / "out.zip"
            self.assertTrue(zip_path.exists())
            with zipfile.ZipFile(zip_path, "r") as zf:
                for member in zf.namelist():
                    if member.endswith("/"):
                        continue
                    content = zf.read(member).decode("utf-8", errors="replace")
                    self.assertNotIn("SYNTHETIC_PEM_756", content, msg=f"PEM leaked in {member}")
                raw_members = [m for m in zf.namelist() if m.startswith("out/raw/") and m.endswith("test.log")]
                self.assertEqual(len(raw_members), 1)
                raw_log = zf.read(raw_members[0]).decode("utf-8")
                self.assertIn("[REDACTED:PEM_PRIVATE_KEY]", raw_log)

    def test_collect_local_preserves_same_named_logs_across_services(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            caller_dir = root / "caller"
            service_dir = root / "service"
            caller_dir.mkdir()
            service_dir.mkdir()
            caller_log = caller_dir / "app.log"
            service_log = service_dir / "app.log"
            caller_log.write_text(
                "2026-12-15T08:59:26Z ERROR actr_hyper::wire::webrtc::signaling: CALLER_FAILURE signaling handshake returned 401\n",
                encoding="utf-8",
            )
            service_log.write_text(
                "2026-12-15T08:59:26Z INFO actr_hyper::lifecycle::node: SERVICE_OK ActrNode started successfully\n",
                encoding="utf-8",
            )
            bundle_dir = root / "out"
            proc = subprocess.run(
                [
                    "bash",
                    str(self.collect_sh),
                    "--out",
                    str(bundle_dir),
                    "--log",
                    f"caller={caller_log}",
                    "--log",
                    f"service={service_log}",
                    "--zip",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, msg=proc.stderr)
            zip_path = root / "out.zip"
            with zipfile.ZipFile(zip_path, "r") as zf:
                raw_logs = sorted(m for m in zf.namelist() if m.startswith("out/raw/") and m.endswith("app.log"))
                self.assertEqual(len(raw_logs), 2)
                parsed_logs = [
                    json.loads(line)
                    for line in zf.read("out/logs.ndjson").decode("utf-8").splitlines()
                    if line.strip()
                ]
                by_service = {rec["service"]: rec["msg"] for rec in parsed_logs}
                self.assertIn("CALLER_FAILURE", by_service.get("caller", ""))
                self.assertIn("SERVICE_OK", by_service.get("service", ""))

    def test_fetch_victoria_rejects_nonempty_out_dir_both_orders(self) -> None:
        sample_span = [
            {
                "_time": "2026-12-15T08:59:26Z",
                "start_time_unix_nano": "1797325166000000000",
                "trace_id": "t-span-1",
                "span_id": "s-1",
                "resource_attr:service.name": "actr-caller",
                "name": "signaling.connect",
                "duration": "1000000",
            }
        ]
        sample_log = [
            {
                "_time": "2026-12-15T08:59:26Z",
                "service.name": "actr-caller",
                "severity_text": "INFO",
                "scope.name": "actr_hyper",
                "_msg": "sample log line",
            }
        ]

        def fake_query(base_url: str, *_args, **_kwargs):
            return sample_span if "vt" in base_url else sample_log

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # Order 1: traces-only, then logs-only into the same dir must fail
            dir1 = root / "order1"
            with mock.patch.object(fetch_victoria, "_query_logsql", side_effect=fake_query):
                with mock.patch.object(
                    sys, "argv", ["fetch_victoria.py", "--vt-url", "https://vt.test", "--out", str(dir1)]
                ):
                    self.assertEqual(fetch_victoria.main(), 0)
                with mock.patch.object(
                    sys, "argv", ["fetch_victoria.py", "--vl-url", "https://vl.test", "--out", str(dir1)]
                ):
                    self.assertNotEqual(fetch_victoria.main(), 0)
                # Fresh directory for logs-only yields text_only_degraded with 0 spans
                dir1_fresh = root / "order1-logs"
                with mock.patch.object(
                    sys, "argv", ["fetch_victoria.py", "--vl-url", "https://vl.test", "--out", str(dir1_fresh)]
                ):
                    self.assertEqual(fetch_victoria.main(), 0)
                facts = build_facts(dir1_fresh)
                self.assertEqual(facts["mode"], "text_only_degraded")
                self.assertEqual(facts["counts"]["spans"], 0)

            # Order 2: logs-only, then traces-only into the same dir must fail
            dir2 = root / "order2"
            with mock.patch.object(fetch_victoria, "_query_logsql", side_effect=fake_query):
                with mock.patch.object(
                    sys, "argv", ["fetch_victoria.py", "--vl-url", "https://vl.test", "--out", str(dir2)]
                ):
                    self.assertEqual(fetch_victoria.main(), 0)
                with mock.patch.object(
                    sys, "argv", ["fetch_victoria.py", "--vt-url", "https://vt.test", "--out", str(dir2)]
                ):
                    self.assertNotEqual(fetch_victoria.main(), 0)
                dir2_fresh = root / "order2-traces"
                with mock.patch.object(
                    sys, "argv", ["fetch_victoria.py", "--vt-url", "https://vt.test", "--out", str(dir2_fresh)]
                ):
                    self.assertEqual(fetch_victoria.main(), 0)
                facts2 = build_facts(dir2_fresh)
                self.assertEqual(facts2["mode"], "spans+logs")
                self.assertEqual(facts2["counts"]["logs"], 0)

    def test_collect_local_redacts_full_cookie_header_and_otlp_attribute_values_in_zip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            log_file = root / "app.log"
            log_file.write_text(
                "2026-12-17T03:00:00Z DEBUG actr_hyper::http: Cookie: theme=dark; session=SYNTH_COOKIE_756\n"
                "2026-12-17T03:00:01Z DEBUG actr_hyper::http: Set-Cookie: sid=SYNTH_SET_COOKIE_756; HttpOnly; Path=/\n"
                "2026-12-17T03:00:02Z DEBUG actr_hyper::http: Cookie: prefs=[dark]; session=SYNTH_PREF_756\n"
                "2026-12-17T03:00:03Z INFO actr_hyper::http: cookie=theme=dark; session=SYNTH_EQ_756\n",
                encoding="utf-8",
            )
            config_file = root / "config.toml"
            config_file.write_text(
                '[custom]\nkey = "SYNTH_KEY_756"\nvalue = "example"\n',
                encoding="utf-8",
            )
            spans_file = root / "s.ndjson"
            spans_file.write_text(
                json.dumps(
                    {
                        "trace_id": "t-otlp-attr-1",
                        "span_id": "s-1",
                        "service": "actr-caller",
                        "name": "http.request",
                        "attributes": [
                            {
                                "key": "authorization",
                                "value": {"stringValue": "Bearer SYNTH_AUTH_756"},
                            },
                            {
                                "key": "http.request.header.cookie",
                                "value": {"stringValue": "theme=dark; session=SYNTH_SPAN_COOKIE_756"},
                            },
                            {
                                "key": "http.headers",
                                "value": {
                                    "kvlistValue": {
                                        "values": [
                                            {
                                                "key": "authorization",
                                                "value": {"stringValue": "Bearer SYNTH_NESTED_AUTH_756"},
                                            }
                                        ]
                                    }
                                },
                            },
                            {
                                "key": "http.method",
                                "value": {"stringValue": "POST"},
                            },
                        ],
                    }
                )
                + "\n",
                encoding="utf-8",
            )
            bundle_dir = root / "out"
            proc = subprocess.run(
                [
                    "bash",
                    str(self.collect_sh),
                    "--out",
                    str(bundle_dir),
                    "--log",
                    str(log_file),
                    "--spans",
                    str(spans_file),
                    "--config",
                    str(config_file),
                    "--zip",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, msg=proc.stderr)
            zip_path = root / "out.zip"
            self.assertTrue(zip_path.exists())
            with zipfile.ZipFile(zip_path, "r") as zf:
                for member in zf.namelist():
                    if member.endswith("/"):
                        continue
                    content = zf.read(member).decode("utf-8", errors="replace")
                    for marker in (
                        "SYNTH_COOKIE_756",
                        "SYNTH_SET_COOKIE_756",
                        "SYNTH_PREF_756",
                        "SYNTH_EQ_756",
                        "SYNTH_KEY_756",
                        "SYNTH_AUTH_756",
                        "SYNTH_SPAN_COOKIE_756",
                        "SYNTH_NESTED_AUTH_756",
                    ):
                        self.assertNotIn(marker, content, msg=f"Marker {marker} leaked in {member}")
                config_redacted = json.loads(zf.read("out/raw/config-redacted.json").decode("utf-8"))
                self.assertEqual(config_redacted["custom"]["key"], "[REDACTED:FIELD]")
                self.assertEqual(config_redacted["custom"]["value"], "example")
                spans_lines = [
                    json.loads(line)
                    for line in zf.read("out/spans.ndjson").decode("utf-8").splitlines()
                    if line.strip()
                ]
                self.assertEqual(len(spans_lines), 1)
                attrs_by_key = {a["key"]: a["value"] for a in spans_lines[0]["attributes"]}
                self.assertEqual(attrs_by_key["authorization"], "[REDACTED:FIELD]")
                self.assertEqual(attrs_by_key["http.request.header.cookie"], "[REDACTED:FIELD]")
                self.assertEqual(
                    attrs_by_key["http.headers"]["kvlistValue"]["values"][0]["value"],
                    "[REDACTED:FIELD]",
                )
                self.assertEqual(attrs_by_key["http.method"], {"stringValue": "POST"})


if __name__ == "__main__":
    unittest.main()
