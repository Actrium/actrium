#!/usr/bin/env python3
"""Export-time redaction helpers for actr-net-triage diagnostic bundles.

Sanitizes private keys, invite codes, bearer/JWT/renewal tokens, TURN secrets,
ICE remotePwd, URL query identity credentials, and PEM blocks before writing
spans, logs, or config summaries into a diagnostic bundle.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import re
import sys
import tomllib
from pathlib import Path
from typing import Any, Tuple

_PEM_BLOCK_RE = re.compile(
    r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
    re.MULTILINE,
)

_PATTERNS: list[tuple[re.Pattern[str], str]] = [
    # PEM private key blocks
    (_PEM_BLOCK_RE, "[REDACTED:PEM_PRIVATE_KEY]"),
    # Authorization Bearer / Basic headers (plain text and JSON-quoted keys)
    (
        re.compile(
            r'(?i)(["\']?authorization["\']?\s*[:=]\s*["\']?(?:bearer|basic)\s+)[^\s"\',;}\]]+'
        ),
        r"\1[REDACTED:AUTH_TOKEN]",
    ),
    # URL query identity / credential params (claims, signature, token, invite, key)
    (
        re.compile(
            r"(?i)([?&](?:claims|signature|token|invite|renewal_token|secret|password|key)=)[^&\s\"'<>]+"
        ),
        r"\1[REDACTED:QUERY_CREDENTIAL]",
    ),
    # ICE SDP password / remotePwd (plain text and JSON-quoted keys)
    (
        re.compile(
            r'(?i)((?:a=ice-pwd:|["\']?(?:remotePwd|remote_pwd|ice[_-]?pwd)["\']?\s*[:=]\s*["\']?))[^\s"\',;\\}\]]+'
        ),
        r"\1[REDACTED:ICE_PWD]",
    ),
    # HTTP Cookie / Set-Cookie headers (quoted or full unquoted header values)
    (
        re.compile(r'(?i)(["\']?(?:set-cookie|cookie)["\']?\s*[:=]\s*)(["\'])([^"\'\r\n]+)\2'),
        r"\1\2[REDACTED:COOKIE]\2",
    ),
    (
        re.compile(r"(?i)(\b(?:set-cookie|cookie)\s*[:=]\s*)([^\r\n]+)"),
        r"\1[REDACTED:COOKIE]",
    ),
    # JSON / TOML / key=value secrets
    (
        re.compile(
            r'(?i)(["\']?(?:private_key|secret_key|signing_key|loran_shared_key|shared_key|'
            r'api_key|turn_secret|renewal_token_secret|renewal_token|access_token|auth_token|'
            r'bearer_token|token|owner_invite|invite_code|password_hash|password|passwd|'
            r'shared_secret|client_proof|x-actr-client-proof|ticket|cookie|credential)["\']?'
            r'\s*[:=]\s*["\']?)([^"\'\s,}\]]+)'
        ),
        r"\1[REDACTED:SECRET]",
    ),
    # JWT tokens (header.payload.signature)
    (
        re.compile(r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b"),
        "[REDACTED:JWT]",
    ),
]

_SENSITIVE_KEY_RE = re.compile(
    r"(?i)(?:authorization|private_key|secret_key|signing_key|shared_key|api_key|client_key|"
    r"secret|password|passwd|ice_pwd|remote_pwd|token|invite|client_proof|ticket|"
    r"signature|claims|actr_credential|relay_credential)"
)

_SENSITIVE_LEAF_KEYS = frozenset(
    {
        "key",
        "authorization",
        "proxy_authorization",
        "cookie",
        "set_cookie",
        "credential",
        "credentials",
    }
)


def _is_sensitive_key(key: str) -> bool:
    """Return True if a structured attribute/header key holds credentials or secrets.

    Normalizes camelCase, kebab-case, and OTel dotted/colon prefixes so structured
    redaction covers every credential and authorization field recognized by text
    redaction without redacting non-secret metadata such as `route_key`, `key_id`,
    or `public_key`.
    """
    norm = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", key).lower().replace("-", "_")
    leaf = re.split(r"[.:]", norm)[-1]
    if leaf in _SENSITIVE_LEAF_KEYS:
        return True
    return bool(_SENSITIVE_KEY_RE.search(norm))


def redact_text(text: str) -> Tuple[str, int]:
    """Return `(redacted_text, replacement_count)`."""
    if not text:
        return text, 0
    total = 0
    out = text
    for pattern, replacement in _PATTERNS:
        out, count = pattern.subn(replacement, out)
        total += count
    return out, total


def redact_log_line(line: str) -> Tuple[str, int]:
    """Redact one log line: apply structured redaction if the line is valid JSON,
    otherwise fall back to plain-text pattern redaction.
    """
    stripped = line.strip()
    if stripped and stripped[0] in ("{", "["):
        try:
            parsed = json.loads(stripped)
        except json.JSONDecodeError:
            parsed = None
        if isinstance(parsed, (dict, list)):
            clean, cnt = redact_obj(parsed)
            return json.dumps(clean, ensure_ascii=False), cnt
    return redact_text(line)


def redact_pem_blocks(text: str) -> Tuple[str, int]:
    """Redact multiline PEM private key blocks across full multi-line text."""
    if not text:
        return text, 0
    return _PEM_BLOCK_RE.subn("[REDACTED:PEM_PRIVATE_KEY]", text)


def redact_log_text(raw_text: str) -> Tuple[str, int]:
    """Redact a full log file: strip multiline PEM blocks first, then apply
    per-line structured JSON or plain-text redaction.
    """
    if not raw_text:
        return raw_text, 0
    without_pem, pem_cnt = redact_pem_blocks(raw_text)
    total = pem_cnt
    out_lines: list[str] = []
    for line in without_pem.splitlines():
        clean, cnt = redact_log_line(line)
        total += cnt
        out_lines.append(clean)
    trailing = "\n" if raw_text.endswith(("\n", "\r")) or out_lines else ""
    return "\n".join(out_lines) + trailing, total


def redact_obj(
    obj: Any,
    *,
    allow_otlp_attributes: bool = True,
    _in_otlp_attr_list: bool = False,
) -> Tuple[Any, int]:
    """Recursively redact sensitive keys and string values in a JSON-like object."""
    if isinstance(obj, str):
        return redact_text(obj)
    if isinstance(obj, list):
        total = 0
        out_list = []
        for item in obj:
            redacted, cnt = redact_obj(
                item,
                allow_otlp_attributes=allow_otlp_attributes,
                _in_otlp_attr_list=_in_otlp_attr_list,
            )
            out_list.append(redacted)
            total += cnt
        return out_list, total
    if isinstance(obj, dict):
        # OTLP KeyValue attributes only within attribute list contexts:
        # {"attributes": [{"key": "<attr_name>", "value": <AnyValue>}, ...]}
        # and {"kvlistValue": {"values": [{"key": ..., "value": ...}, ...]}}
        if (
            allow_otlp_attributes
            and _in_otlp_attr_list
            and len(obj) == 2
            and isinstance(obj.get("key"), str)
            and "value" in obj
        ):
            attr_name, name_cnt = redact_text(obj["key"])
            attr_val = obj["value"]
            if _is_sensitive_key(obj["key"]):
                if attr_val not in (None, "", [], {}):
                    return {"key": attr_name, "value": "[REDACTED:FIELD]"}, name_cnt + 1
                return {"key": attr_name, "value": attr_val}, name_cnt
            redacted_val, val_cnt = redact_obj(
                attr_val,
                allow_otlp_attributes=allow_otlp_attributes,
                _in_otlp_attr_list=False,
            )
            return {"key": attr_name, "value": redacted_val}, name_cnt + val_cnt
        total = 0
        out_dict = {}
        for k, v in obj.items():
            if isinstance(k, str) and _is_sensitive_key(k):
                if v not in (None, "", []):
                    out_dict[k] = "[REDACTED:FIELD]"
                    total += 1
                else:
                    out_dict[k] = v
            elif allow_otlp_attributes and k == "attributes" and isinstance(v, list):
                redacted, cnt = redact_obj(
                    v,
                    allow_otlp_attributes=allow_otlp_attributes,
                    _in_otlp_attr_list=True,
                )
                out_dict[k] = redacted
                total += cnt
            elif (
                allow_otlp_attributes
                and k == "kvlistValue"
                and isinstance(v, dict)
                and isinstance(v.get("values"), list)
            ):
                kv_out = {}
                kv_total = 0
                for sub_k, sub_v in v.items():
                    if sub_k == "values" and isinstance(sub_v, list):
                        redacted_sub, cnt = redact_obj(
                            sub_v,
                            allow_otlp_attributes=allow_otlp_attributes,
                            _in_otlp_attr_list=True,
                        )
                    else:
                        redacted_sub, cnt = redact_obj(
                            sub_v,
                            allow_otlp_attributes=allow_otlp_attributes,
                            _in_otlp_attr_list=False,
                        )
                    kv_out[sub_k] = redacted_sub
                    kv_total += cnt
                out_dict[k] = kv_out
                total += kv_total
            else:
                redacted, cnt = redact_obj(
                    v,
                    allow_otlp_attributes=allow_otlp_attributes,
                    _in_otlp_attr_list=False,
                )
                out_dict[k] = redacted
                total += cnt
        return out_dict, total
    return obj, 0


def redact_ndjson_file(src: Path, dst: Path) -> dict[str, int]:
    """Parse, validate, and structurally redact an NDJSON file (e.g. local spans).

    Raises ValueError on any unparseable JSON line or non-object JSON record so
    callers fail safely without writing unredacted or partial output.
    """
    records: list[dict[str, Any]] = []
    redaction_total = 0

    with src.open("r", encoding="utf-8") as fh:
        for line_no, raw in enumerate(fh, start=1):
            stripped = raw.strip()
            if not stripped:
                continue
            try:
                parsed = json.loads(stripped)
            except json.JSONDecodeError as exc:
                raise ValueError(
                    f"Unparseable JSON record in '{src}' at line {line_no}: {exc.msg}"
                ) from exc
            if not isinstance(parsed, dict):
                raise ValueError(
                    f"Expected JSON object in '{src}' at line {line_no}, got {type(parsed).__name__}"
                )
            clean, cnt = redact_obj(parsed)
            redaction_total += cnt
            records.append(clean)

    dst.parent.mkdir(parents=True, exist_ok=True)
    tmp = dst.with_name(dst.name + ".tmp")
    try:
        with tmp.open("w", encoding="utf-8") as out:
            for rec in records:
                out.write(json.dumps(rec, ensure_ascii=False) + "\n")
        tmp.replace(dst)
    except Exception:
        if tmp.exists():
            tmp.unlink()
        raise

    return {"record_count": len(records), "redaction_count": redaction_total}


def _json_default(value: Any) -> str:
    if isinstance(value, (dt.datetime, dt.date, dt.time)):
        return value.isoformat()
    return str(value)


def redact_toml_file(src: Path, dst: Path) -> dict[str, int]:
    """Parse, validate, and recursively redact a TOML config into redacted JSON.

    Fails closed (raises ValueError) on malformed TOML without writing output.
    """
    raw = src.read_text(encoding="utf-8")
    try:
        parsed = tomllib.loads(raw)
    except tomllib.TOMLDecodeError as exc:
        raise ValueError(f"Malformed TOML config in '{src}': {exc}") from exc

    clean, redaction_total = redact_obj(parsed, allow_otlp_attributes=False)

    dst.parent.mkdir(parents=True, exist_ok=True)
    tmp = dst.with_name(dst.name + ".tmp")
    try:
        tmp.write_text(
            json.dumps(clean, ensure_ascii=False, indent=2, sort_keys=True, default=_json_default)
            + "\n",
            encoding="utf-8",
        )
        tmp.replace(dst)
    except Exception:
        if tmp.exists():
            tmp.unlink()
        raise

    return {"redaction_count": redaction_total}


def main() -> int:
    parser = argparse.ArgumentParser(description="Structurally redact an NDJSON or TOML file")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--redact-ndjson", help="Input NDJSON file")
    group.add_argument("--redact-toml", help="Input TOML config file")
    parser.add_argument("--output", required=True, help="Output redacted file path")
    args = parser.parse_args()
    try:
        if args.redact_ndjson:
            stats = redact_ndjson_file(Path(args.redact_ndjson), Path(args.output))
        else:
            stats = redact_toml_file(Path(args.redact_toml), Path(args.output))
    except (OSError, ValueError) as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return 1
    print(json.dumps(stats, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
