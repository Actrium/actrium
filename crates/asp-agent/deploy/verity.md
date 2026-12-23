# Opt-in fs-verity cache for prepositioned Linux VM packages

Deploy matching versions of asp-agent (both modes) and actr with the OCI
engine. Existing VM pools keep private snapshots unless configured. This
cache covers the signed OCI archive. It does not cache writable service
state or JIT products, validate a separate model or runtime overlay, or
replace GPU authorization, storage budgets or deployment checks.

## Admission

Use a dedicated operator-controlled mount supporting SHA-256 fs-verity.
Keep its mount point, all ancestors and the .verified directory root-owned,
with no group or other write access. Grant both service identities traversal
and read access to the files. Do not put this volume inside a workload state
directory. Use a separate immutable filename for each version.

1. Obtain the exact signed ZIP digest and Publisher public key from the approved
   release independently. Stage a regular, single-link file under its registered
   filename in the cache directory. Close all writers. Enable fs-verity on this
   copy. This step is irreversible for the inode. Retain the source separately.
2. Run full admission once on the sealed file. The verifier checks the complete
   archive SHA-256, signature, every signed entry and the image layout, using
   one streaming pass over large resources. Allow private temporary space for
   code and metadata. Publish only the successful receipt via an atomic rename.
3. Configure the protected directory in the Agent and workload systemd units
   that should use it. The child actr runtime inherits the setting. For a
   per-service rollout, an existing Agent can keep inspecting the original
   local package while the workload uses its admitted copy of the same digest.
   Reuse the existing signed Loran registration and pool assignment.

Example for a new, unpublished file on an already provisioned volume, using
a read group shared by the Agent, workload and trusted admission account.
Run from the operator account with the indicated environment variables.

```sh
set -eu
umask 077
: "${CACHE:?}" "${NAME:?}" "${PUBLIC_KEY_BASE64:?}" "${ARCHIVE_SHA256:?}" "${READ_GROUP:?}" "${VERIFIER:?}"
case "$NAME" in *[!A-Za-z0-9_.+-]*|.*|*..*) exit 1 ;; *.actr) ;; *) exit 1 ;; esac
install -d -o root -g "$READ_GROUP" -m 0750 "$CACHE/.verified"
test ! -e "$CACHE/.verified/$NAME"
fsverity enable --hash-alg sha256 "$CACHE/$NAME"
chown root:"$READ_GROUP" "$CACHE/$NAME"
chmod 0440 "$CACHE/$NAME"
receipt=$(mktemp "$CACHE/.verified/.new-XXXXXXXX")
trap 'rm -f "$receipt"' EXIT
runuser -u "$VERIFIER" -- env RUST_LOG=off /usr/local/bin/asp-agent admit-verity \
    --directory "$CACHE" --filename "$NAME" --sha256 "$ARCHIVE_SHA256" \
    --public-key "$PUBLIC_KEY_BASE64" >"$receipt"
chown root:"$READ_GROUP" "$receipt"
chmod 0440 "$receipt"
mv -T "$receipt" "$CACHE/.verified/$NAME"
```

The verifier executable and account are trusted by the operator. Never accept
a receipt shipped with a package or supplied by the workload.

```ini
[Unit]
RequiresMountsFor=/data/actr/verified

[Service]
Environment=ACTR_LOCAL_VERITY_DIR=/data/actr/verified
ReadOnlyPaths=/data/actr/verified
```

## Restart and invalidation

With this setting the sealed directory is authoritative for local OCI files.
All local packages for the configured unit need admission. A missing or invalid
receipt, non-verity file, different measurement, unsafe path or changed deployment
digest fails closed. There is no network fallback. Remote downloads keep their
existing validation path. Do not direct remote or writable package storage into
the cache.

Both the workload and Hyper reopen the protected file, compare the measurement,
authenticate the manifest and verify the OCI image and small resources. Resources
larger than the metadata limit (1 MiB) are not materialized on cache hits. The
kernel checks their contents on access. Detecting corruption of unread blocks
requires an explicit scrub. The kernel file measurement differs from the ZIP
SHA-256 and cannot replace the signed release identity.

For an upgrade, admit a new filename and change the registration and template
through the usual workflow. Retire old receipts first, then remove unused
archives after workloads stop. To roll back, remove the unit override and
restore the registered original archive before restarting. Keep the old package
while a rollout is active.
