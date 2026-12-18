#!/usr/bin/env python3
"""Build and sign the Olyvo update feed JSON.

The feed is a schema-1 signed envelope. The RSA PKCS#1 v1.5 / SHA-256
signature covers the exact payload bytes. Release builds verify it against
assets/update-signing-public.pem; the private key never enters this repo.

Example:
  python3 scripts/make_update_manifest.py \
    --version 0.2.0 --notes-file release-notes.md \
    --url-base https://github.com/Lhy723/olyvo/releases/download/v0.2.0 \
    --artifact macos-aarch64=target/package/Olyvo-0.2.0-arm64-update.zip \
    --private-key "$HOME/.config/olyvo/release/update-signing-key.pem" \
    --verify-key assets/update-signing-public.pem \
    --output target/package/olyvo-update.json
"""

import argparse
import base64
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

VERSION_RE = re.compile(r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$")
TARGET_RE = re.compile(r"^[a-z0-9_-]{1,64}$")
MAX_NOTES = 32 * 1024
MAX_ARCHIVE = 1_500_000_000


def fail(message: str) -> None:
    print(f"make_update_manifest: {message}", file=sys.stderr)
    raise SystemExit(2)


def parse_artifact(raw: str) -> tuple[str, Path]:
    if "=" not in raw:
        fail("--artifact must be TARGET=PATH (for example macos-aarch64=...zip)")
    target, path = raw.split("=", 1)
    if not TARGET_RE.fullmatch(target):
        fail(f"invalid target name: {target!r}")
    archive = Path(path)
    if not archive.is_file():
        fail(f"artifact does not exist: {archive}")
    size = archive.stat().st_size
    if size == 0 or size > MAX_ARCHIVE:
        fail(f"artifact size outside 1..{MAX_ARCHIVE}: {archive} ({size})")
    return target, archive


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--version", required=True)
    parser.add_argument("--notes", default=None)
    parser.add_argument("--notes-file", default=None)
    parser.add_argument("--url-base", required=True, help="URL directory containing the archives (no trailing slash needed)")
    parser.add_argument("--artifact", action="append", default=[], metavar="TARGET=PATH")
    parser.add_argument("--private-key", required=True)
    parser.add_argument("--verify-key", default=None)
    parser.add_argument("--output", required=True)
    args = parser.parse_args()

    if args.notes is not None and args.notes_file is not None:
        fail("use either --notes or --notes-file, not both")
    if args.notes_file is not None:
        notes = Path(args.notes_file).read_text(encoding="utf-8").strip()
    else:
        notes = (args.notes or "").strip()
    if len(notes.encode("utf-8")) > MAX_NOTES:
        fail("release notes exceed 32 KiB")
    if "\x00" in notes:
        fail("release notes contain NUL")
    if not VERSION_RE.fullmatch(args.version):
        fail("--version must be MAJOR.MINOR.PATCH without a leading zero or suffix")
    if not args.artifact:
        fail("at least one --artifact TARGET=PATH is required")

    url_base = args.url_base.rstrip("/")
    if not (
        url_base.startswith("https://")
        or url_base.startswith("http://127.0.0.1")
        or url_base.startswith("http://localhost")
    ):
        fail("--url-base must be https (http loopback is allowed for local testing)")

    targets = []
    seen = set()
    for raw in args.artifact:
        target, archive = parse_artifact(raw)
        if target in seen:
            fail(f"duplicate target: {target}")
        seen.add(target)
        data = archive.read_bytes()
        targets.append(
            {
                "target": target,
                "url": f"{url_base}/{archive.name}",
                "sha256": hashlib.sha256(data).hexdigest(),
                "size": len(data),
            }
        )

    manifest = {"schema": 1, "version": args.version, "notes": notes, "targets": targets}
    payload = json.dumps(manifest, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode("utf-8")

    key = Path(args.private_key)
    if not key.is_file():
        fail(f"private key not found: {key}")
    mode = key.stat().st_mode & 0o777
    if mode & 0o077:
        fail(f"private key permissions are too open ({oct(mode)}); chmod 600 {key}")

    with tempfile.TemporaryDirectory(prefix="olyvo-update-sign-") as tmp:
        payload_path = Path(tmp) / "payload.json"
        signature_path = Path(tmp) / "payload.sig"
        payload_path.write_bytes(payload)
        proc = subprocess.run(
            ["openssl", "dgst", "-sha256", "-sign", str(key), "-out", str(signature_path), str(payload_path)],
            capture_output=True,
            text=True,
        )
        if proc.returncode != 0:
            fail(f"openssl signing failed: {proc.stderr.strip()[:300]}")
        signature = signature_path.read_bytes()
        if not 64 <= len(signature) <= 1024:
            fail("unexpected signature length")
        if args.verify_key:
            proc = subprocess.run(
                ["openssl", "dgst", "-sha256", "-verify", args.verify_key, "-signature", str(signature_path), str(payload_path)],
                capture_output=True,
                text=True,
            )
            if proc.returncode != 0 or "Verified OK" not in proc.stdout:
                fail("signature does not verify with the committed public key; refusing to write feed")

    envelope = {
        "schema": 1,
        "payload": base64.b64encode(payload).decode("ascii"),
        "signature": base64.b64encode(signature).decode("ascii"),
    }
    out = Path(args.output)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(envelope, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    os.chmod(out, 0o644)
    print(f"wrote {out} for version {args.version} ({len(targets)} target(s))")


if __name__ == "__main__":
    main()
