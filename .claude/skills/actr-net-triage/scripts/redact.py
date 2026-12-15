#!/usr/bin/env python3
"""Export-time redaction helpers for actr-net-triage diagnostic bundles.

Sanitizes private keys, invite codes, bearer/JWT/renewal tokens, TURN secrets,
ICE remotePwd, URL query identity credentials, and PEM blocks before writing
spans, logs, or config summaries into a diagnostic bundle.
"""

from __future__ import annotations

import re
from typing import Any, Tuple

_PATTERNS: list[tuple[re.Pattern[str], str]] = [
    # PEM private key blocks
    (
        re.compile(
            r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
            re.MULTILINE,
        ),
        "[REDACTED:PEM_PRIVATE_KEY]",
    ),
    # Authorization Bearer / Basic headers
    (
        re.compile(r"(?i)(authorization\s*[:=]\s*(?:bearer|basic)\s+)[^\s\"',;]+"),
        r"\1[REDACTED:AUTH_TOKEN]",
    ),
    # URL query identity / credential params (claims, signature, token, invite, key)
    (
        re.compile(
            r"(?i)([?&](?:claims|signature|token|invite|renewal_token|secret|password|key)=)[^&\s\"'<>]+"
        ),
        r"\1[REDACTED:QUERY_CREDENTIAL]",
    ),
    # ICE SDP password / remotePwd
    (
        re.compile(r"(?i)((?:a=ice-pwd:|remotePwd\s*[:=]\s*\"?|ice[_-]?pwd\s*[:=]\s*\"?))[^\s\"',;\\]+"),
        r"\1[REDACTED:ICE_PWD]",
    ),
    # JSON / TOML / key=value secrets
    (
        re.compile(
            r'(?i)(["\']?(?:private_key|secret_key|signing_key|loran_shared_key|turn_secret|'
            r'renewal_token_secret|renewal_token|owner_invite|invite_code|password_hash|'
            r'password|shared_secret|client_proof|x-actr-client-proof|ticket)["\']?'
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
    r"(?i)(private_key|secret|password|renewal_token|owner_invite|invite|client_proof|turn_secret|ticket|signature|claims|ice_pwd|remotepwd)"
)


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


def redact_obj(obj: Any) -> Tuple[Any, int]:
    """Recursively redact sensitive keys and string values in a JSON-like object."""
    if isinstance(obj, str):
        return redact_text(obj)
    if isinstance(obj, list):
        total = 0
        out_list = []
        for item in obj:
            redacted, cnt = redact_obj(item)
            out_list.append(redacted)
            total += cnt
        return out_list, total
    if isinstance(obj, dict):
        total = 0
        out_dict = {}
        for k, v in obj.items():
            if isinstance(k, str) and _SENSITIVE_KEY_RE.search(k):
                if v not in (None, "", []):
                    out_dict[k] = "[REDACTED:FIELD]"
                    total += 1
                else:
                    out_dict[k] = v
            else:
                redacted, cnt = redact_obj(v)
                out_dict[k] = redacted
                total += cnt
        return out_dict, total
    return obj, 0
