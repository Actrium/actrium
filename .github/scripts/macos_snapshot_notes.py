"""Refresh the generated block in a macOS snapshot release's Markdown body."""

import json
import sys
from datetime import datetime, timezone

START = "<!-- actrium-macos-build:start -->"
END = "<!-- actrium-macos-build:end -->"


def update_notes(body, metadata):
    block = f"{START}\n{metadata}\n{END}"
    if START not in body and END not in body:
        if not body:
            return block + "\n"
        separator = "\n" if body.endswith("\n") else "\n\n"
        return body + separator + block + "\n"

    prefix, _, remainder = body.partition(START)
    _, delimiter, suffix = remainder.partition(END)
    if not delimiter or body.count(START) != 1 or body.count(END) != 1:
        raise SystemExit("Invalid macOS build metadata markers in the existing release notes")
    return prefix + block + suffix


if __name__ == "__main__":
    existing = json.load(sys.stdin)["body"] or ""
    built = datetime.now(timezone.utc).strftime("%Y-%m-%d %H:%M:%S")
    signed, notarized = sys.argv[2:]
    if signed != "true":
        signing = (
            "Unsigned and unnotarized preview for isolated testing. "
            "The Renderer lacks the App Sandbox entitlement, and both apps lack "
            "their shared App Group entitlement."
        )
    elif notarized == "true":
        signing = "Developer ID signed and notarized."
    else:
        signing = "Developer ID signed (unnotarized)."
    metadata = (
        f"Commit: {sys.argv[1]}\n\n"
        f"Built: {built} (UTC)\n\n"
        f"Apple Silicon, macOS 26.1 or later. {signing}"
    )
    sys.stdout.write(update_notes(existing, metadata))
