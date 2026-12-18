#!/usr/bin/env bash
#
# Reproducible macOS .app bundle for Olyvo (R3 packaging gate).
#
# What it does, in order:
#   1. verifies the toolchain and the installed rclone version (>= 1.76.0);
#   2. builds `olyvo-desktop` in release mode;
#   3. assembles `Olyvo.app` with Info.plist, the binary, an optional icon,
#      an optional bundled rclone and an SBOM (crate licences);
#   4. signs / notarizes only when the caller supplies credentials;
#   5. runs the structural + rclone self-checks and prints an honest summary.
#
# Everything is parameterised by environment variables; nothing is hard-coded
# to one machine.
#
#   OLYVO_OUT            output directory              (default: target/package)
#   OLYVO_ARCH           arm64 | x86_64                (default: uname -m)
#   OLYVO_VERSION        CFBundleShortVersionString     (default: workspace version)
#   OLYVO_BUNDLE_ID      CFBundleIdentifier             (default: app.olyvo.desktop)
#   OLYVO_RCLONE_BIN     rclone to embed                (default: rclone on PATH)
#   OLYVO_BUNDLE_RCLONE  1 to copy rclone into the app  (default: 1)
#   OLYVO_VARIANT        full | lite  (default: full). "lite" omits the bundled
#                        rclone and names the artefacts -lite, for users who
#                        already have rclone on PATH
#   OLYVO_ICON           .icns or 1024px .png           (default: none)
#   OLYVO_CODESIGN_IDENTITY  Developer ID Application: … (default: unsigned)
#   OLYVO_NOTARY_PROFILE     notarytool keychain profile (default: skip)
#   OLYVO_SKIP_BUILD     1 to reuse the selected architecture's release binary
#   OLYVO_BUILD_DMG      1 to also build Olyvo-<version>-<arch>.dmg (+ .sha256)
#                        with an /Applications shortcut inside
#
# Honesty contract: without a signing identity the script produces an
# UNSIGNED local test bundle and says so. It never claims GUI verification —
# double-clicking the bundle is a human step.
#
# Usage: scripts/package_macos.sh
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

OUT_DIR="${OLYVO_OUT:-$ROOT/target/package}"
APP_NAME="Olyvo"
APP="$OUT_DIR/$APP_NAME.app"
MIN_RCLONE="1.76.0"

fail() {
  printf 'package_macos: %s\n' "$*" >&2
  exit 1
}

note() {
  printf 'package_macos: %s\n' "$*"
}

HOST_ARCH="$(uname -m)"
ARCH="${OLYVO_ARCH:-$HOST_ARCH}"
case "$ARCH" in
  arm64) RUST_TARGET="aarch64-apple-darwin" ;;
  x86_64) RUST_TARGET="x86_64-apple-darwin" ;;
  *) fail "OLYVO_ARCH must be arm64 or x86_64 (got '$ARCH')" ;;
esac
HOST_RUST_TARGET="$(rustc -vV | sed -n 's/^host: //p')"
if [[ "$RUST_TARGET" == "$HOST_RUST_TARGET" ]]; then
  BINARY_SRC="$ROOT/target/release/olyvo-desktop"
else
  BINARY_SRC="$ROOT/target/$RUST_TARGET/release/olyvo-desktop"
fi
note "architecture: $ARCH (rust target: $RUST_TARGET)"

VARIANT="${OLYVO_VARIANT:-full}"
case "$VARIANT" in
  full | lite) ;;
  *) fail "OLYVO_VARIANT must be full or lite (got '$VARIANT')" ;;
esac
if [[ "$VARIANT" == "lite" ]]; then
  OLYVO_BUNDLE_RCLONE=0
  note "lite variant: rclone will NOT be bundled; the app needs one on PATH"
fi

print_size_summary() {
  python3 - "$BINARY_SRC" "$APP" "${DMG:-}" "$APP/Contents/Resources/olyvo.icns" <<'PY'
import os
import sys

binary, app, dmg, icon = sys.argv[1:]

def file_bytes(path):
    return os.path.getsize(path) if path and os.path.isfile(path) else None

def app_bytes(path):
    if not path or not os.path.isdir(path):
        return None
    total = 0
    for root, _, files in os.walk(path):
        for name in files:
            candidate = os.path.join(root, name)
            if os.path.isfile(candidate) and not os.path.islink(candidate):
                total += os.path.getsize(candidate)
    return total

rows = [
    ("olyvo-desktop", file_bytes(binary)),
    ("Olyvo.app", app_bytes(app)),
    ("DMG", file_bytes(dmg)),
    ("olyvo.icns", file_bytes(icon)),
]
print("package_macos: artifact size summary (exact bytes / decimal MB)")
for label, size in rows:
    if size is None:
        print(f"package_macos:   {label}: not built")
    else:
        print(f"package_macos:   {label}: {size:,} bytes / {size / 1_000_000:.3f} MB")

binary_size = rows[0][1]
icon_size = rows[3][1]
if binary_size is not None and binary_size > 22_000_000:
    print("package_macos: REGRESSION WARNING: olyvo-desktop exceeds 22 MB")
if icon_size is not None and icon_size > 400_000:
    print("package_macos: REGRESSION WARNING: olyvo.icns exceeds 400 KB")
PY
}

if [[ "$(uname -s)" != "Darwin" ]]; then
  fail "this script assembles a macOS .app bundle and must run on macOS"
fi

command -v cargo >/dev/null 2>&1 || fail "cargo is not on PATH"
command -v python3 >/dev/null 2>&1 || fail "python3 is required for version checks and the SBOM"

# --- rclone discovery + version floor ------------------------------------
RCLONE_BIN="${OLYVO_RCLONE_BIN:-$(command -v rclone || true)}"
if [[ "${OLYVO_BUNDLE_RCLONE:-1}" == "1" ]]; then
  [[ -n "$RCLONE_BIN" && -x "$RCLONE_BIN" ]] \
    || fail "rclone >= $MIN_RCLONE is required (set OLYVO_RCLONE_BIN or install rclone); use OLYVO_BUNDLE_RCLONE=0 to omit it"
  RCLONE_VERSION_LINE="$("$RCLONE_BIN" version 2>/dev/null | head -n 1 || true)"
  [[ -n "$RCLONE_VERSION_LINE" ]] || fail "could not read 'rclone version' from $RCLONE_BIN"
  python3 - "$RCLONE_VERSION_LINE" "$MIN_RCLONE" <<'PY' || fail "installed rclone is older than $MIN_RCLONE"
import re
import sys

line, minimum = sys.argv[1], sys.argv[2]
match = re.search(r"v(\d+)\.(\d+)(?:\.(\d+))?", line)
if not match:
    print(f"package_macos: unparseable rclone version: {line!r}", file=sys.stderr)
    raise SystemExit(1)
found = tuple(int(part or 0) for part in match.groups())
want = tuple(int(part) for part in minimum.split("."))
if found < want:
    print(f"package_macos: rclone {'.'.join(map(str, found))} < {minimum}", file=sys.stderr)
    raise SystemExit(1)
print(f"package_macos: rclone {'.'.join(map(str, found))} satisfies >= {minimum}")
PY
  lipo -verify_arch "$ARCH" "$RCLONE_BIN" >/dev/null 2>&1 \
    || fail "rclone at $RCLONE_BIN does not contain the requested $ARCH architecture; set OLYVO_RCLONE_BIN or OLYVO_BUNDLE_RCLONE=0"
  note "rclone: $RCLONE_VERSION_LINE"
else
  note "rclone will NOT be bundled (OLYVO_BUNDLE_RCLONE=0); the app needs one on PATH"
fi

# --- build ----------------------------------------------------------------
if [[ "${OLYVO_SKIP_BUILD:-0}" != "1" ]]; then
  note "building olyvo-desktop (release, $ARCH)…"
  if [[ "$RUST_TARGET" == "$HOST_RUST_TARGET" ]]; then
    cargo build --release -p olyvo-desktop
  else
    cargo build --release -p olyvo-desktop --target "$RUST_TARGET"
  fi
fi
[[ -x "$BINARY_SRC" ]] || fail "missing $ARCH release binary at $BINARY_SRC (run without OLYVO_SKIP_BUILD)"
lipo -verify_arch "$ARCH" "$BINARY_SRC" >/dev/null 2>&1 \
  || fail "binary at $BINARY_SRC does not contain the requested $ARCH architecture"

VERSION="${OLYVO_VERSION:-$(python3 - "$ROOT/Cargo.toml" <<'PY'
import re
import sys

text = open(sys.argv[1], encoding="utf-8").read()
match = re.search(r'^version\s*=\s*"([^"]+)"', text, re.MULTILINE)
print(match.group(1) if match else "0.0.0")
PY
)}"
BUNDLE_ID="${OLYVO_BUNDLE_ID:-app.olyvo.desktop}"

# --- bundle skeleton ------------------------------------------------------
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/licenses"
install -m 0755 "$BINARY_SRC" "$APP/Contents/MacOS/olyvo-desktop"

# A built icon is used by default; the artwork is still a placeholder (see
# assets/icon/README.md), so this can be overridden with OLYVO_ICON.
if [[ -z "${OLYVO_ICON:-}" && -f "$ROOT/assets/icon/AppIcon.icns" ]]; then
  OLYVO_ICON="$ROOT/assets/icon/AppIcon.icns"
  note "icon: assets/icon/AppIcon.icns (placeholder artwork)"
fi

ICON_KEY=""
if [[ -n "${OLYVO_ICON:-}" ]]; then
  [[ -f "$OLYVO_ICON" ]] || fail "OLYVO_ICON does not point at a file: $OLYVO_ICON"
  case "$OLYVO_ICON" in
    *.icns)
      install -m 0644 "$OLYVO_ICON" "$APP/Contents/Resources/olyvo.icns"
      ;;
    *.png)
      ICONSET="$OUT_DIR/olyvo.iconset"
      rm -rf "$ICONSET"
      mkdir -p "$ICONSET"
      for size in 16 32 64 128 256 512; do
        sips -z "$size" "$size" "$OLYVO_ICON" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
        double=$((size * 2))
        sips -z "$double" "$double" "$OLYVO_ICON" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
      done
      iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/olyvo.icns"
      rm -rf "$ICONSET"
      ;;
    *)
      fail "OLYVO_ICON must be a .icns or .png file"
      ;;
  esac
  ICON_KEY="  <key>CFBundleIconFile</key><string>olyvo.icns</string>"
else
  note "no OLYVO_ICON given: the bundle ships without an icon (honest default)"
fi

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>zh_CN</string>
  <key>CFBundleExecutable</key><string>olyvo-desktop</string>
  <key>CFBundleIdentifier</key><string>${BUNDLE_ID}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>${APP_NAME}</string>
  <key>CFBundleDisplayName</key><string>${APP_NAME}</string>
  <key>CFBundleGetInfoString</key><string>Olyvo ${VERSION}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleSupportedPlatforms</key><array><string>MacOSX</string></array>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHumanReadableCopyright</key><string>Copyright © 2026 Olyvo Contributors</string>
  <key>NSHighResolutionCapable</key><true/>
${ICON_KEY}
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist" >/dev/null || fail "generated Info.plist is invalid"

if [[ "${OLYVO_BUNDLE_RCLONE:-1}" == "1" ]]; then
  install -m 0755 "$RCLONE_BIN" "$APP/Contents/Resources/rclone"
  note "bundled rclone: $(basename "$RCLONE_BIN")"
fi

# --- SBOM (licences, no network) -----------------------------------------
note "writing SBOM…"
python3 - "$ROOT" > "$APP/Contents/Resources/SBOM.txt" <<'PY'
import json
import subprocess
import sys

root = sys.argv[1]
def metadata():
    for extra in (["--offline"], []):
        try:
            return json.loads(
                subprocess.check_output(
                    ["cargo", "metadata", "--format-version", "1", *extra],
                    cwd=root,
                    text=True,
                )
            )
        except (subprocess.CalledProcessError, json.JSONDecodeError):
            continue
    raise SystemExit("could not read `cargo metadata` for the SBOM")


meta = metadata()
rows = []
for package in meta.get("packages", []):
    rows.append(
        (
            package.get("name", "?"),
            package.get("version", "?"),
            package.get("license") or "UNKNOWN",
            package.get("source") or "workspace",
        )
    )
rows.sort()
print("Olyvo SBOM — third-party crates and licences")
print("Generated from `cargo metadata`; a dependency inventory, not a legal review.")
print()
for name, version, license_text, source in rows:
    print(f"{name} {version} | {license_text} | {source}")
PY

if [[ "${OLYVO_BUNDLE_RCLONE:-1}" == "1" ]]; then
  RCLONE_PREFIX="$(dirname "$(dirname "$RCLONE_BIN")")"
  # Homebrew keeps the licence in the Cellar, not next to the linked binary, so
  # a plain `dirname` walk never finds it.
  CELLAR_COPYING="$(ls -1d /opt/homebrew/Cellar/rclone/*/COPYING 2>/dev/null | tail -n 1 || true)"
  for candidate in \
    "$RCLONE_PREFIX/LICENSE" "$RCLONE_PREFIX/COPYING" \
    "/opt/homebrew/opt/rclone/COPYING" "/usr/local/opt/rclone/COPYING" \
    "${CELLAR_COPYING:-}" "/usr/local/share/doc/rclone/COPYING"; do
    [[ -n "$candidate" ]] || continue
    if [[ -f "$candidate" ]]; then
      install -m 0644 "$candidate" "$APP/Contents/Resources/licenses/rclone-LICENSE"
      break
    fi
  done
  if [[ ! -f "$APP/Contents/Resources/licenses/rclone-LICENSE" ]]; then
    note "rclone licence text not found next to the binary; record it manually before distributing"
  fi
fi

# --- signing / notarization (opt-in) -------------------------------------
SIGNED=0
if [[ -n "${OLYVO_CODESIGN_IDENTITY:-}" ]]; then
  note "codesigning with '${OLYVO_CODESIGN_IDENTITY}'…"
  codesign --force --deep --options runtime --timestamp \
    --sign "${OLYVO_CODESIGN_IDENTITY}" "$APP"
  codesign --verify --strict "$APP" || fail "codesign verification failed"
  SIGNED=1
else
  note "no OLYVO_CODESIGN_IDENTITY: producing an UNSIGNED local test bundle"
fi

if [[ -n "${OLYVO_NOTARY_PROFILE:-}" ]]; then
  [[ "$SIGNED" == "1" ]] || fail "notarization requires OLYVO_CODESIGN_IDENTITY"
  ZIP="$OUT_DIR/$APP_NAME-$VERSION.zip"
  rm -f "$ZIP"
  ditto -c -k --keepParent "$APP" "$ZIP"
  note "submitting for notarization (profile ${OLYVO_NOTARY_PROFILE})…"
  xcrun notarytool submit "$ZIP" --keychain-profile "${OLYVO_NOTARY_PROFILE}" --wait
  xcrun stapler staple "$APP"
  note "notarization stapled"
fi

# --- self-checks ---------------------------------------------------------
[[ -x "$APP/Contents/MacOS/olyvo-desktop" ]] || fail "app binary is missing or not executable"
file "$APP/Contents/MacOS/olyvo-desktop" | grep -q "Mach-O" || fail "app binary is not a Mach-O executable"

if [[ -x "$APP/Contents/Resources/rclone" ]]; then
  BUNDLED_VERSION="$("$APP/Contents/Resources/rclone" version 2>/dev/null | head -n 1 || true)"
  [[ -n "$BUNDLED_VERSION" ]] || fail "bundled rclone failed its version self-check"
  python3 - "$BUNDLED_VERSION" "$MIN_RCLONE" <<'PY' || fail "bundled rclone is below $MIN_RCLONE"
import re
import sys

line, minimum = sys.argv[1], sys.argv[2]
match = re.search(r"v(\d+)\.(\d+)(?:\.(\d+))?", line)
found = tuple(int(part or 0) for part in match.groups()) if match else (0, 0, 0)
want = tuple(int(part) for part in minimum.split("."))
raise SystemExit(0 if found >= want else 1)
PY
  note "bundled rclone self-check: $BUNDLED_VERSION"
fi

note "bundle: $APP ($VARIANT)"
note "size: $(du -sh "$APP" | cut -f1)"
if [[ "$SIGNED" == "1" ]]; then
  note "signature: Developer ID (${OLYVO_CODESIGN_IDENTITY})"
else
  note "signature: NONE — local test bundle only; Gatekeeper will block a double-click"
fi
# --- optional disk image (R3 distribution) -------------------------------
if [[ "${OLYVO_BUILD_DMG:-0}" == "1" ]]; then
  if [[ "$VARIANT" == "lite" ]]; then
    DMG="$OUT_DIR/$APP_NAME-$VERSION-$ARCH-lite.dmg"
  else
    DMG="$OUT_DIR/$APP_NAME-$VERSION-$ARCH.dmg"
  fi
  STAGE="$(mktemp -d "${TMPDIR:-/tmp}/olyvo-dmg.XXXXXX")"
  trap 'rm -rf "$STAGE"' EXIT
  cp -R "$APP" "$STAGE/"
  ln -s /Applications "$STAGE/Applications"
  rm -f "$DMG" "$DMG.sha256"
  note "building disk image (this copies the bundle twice)…"
  hdiutil create -volname "$APP_NAME" -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null \
    || fail "hdiutil could not create $DMG"
  shasum -a 256 "$DMG" > "$DMG.sha256" || fail "could not checksum $DMG"
  if [[ "$SIGNED" == "1" ]]; then
    codesign --force --timestamp --sign "$OLYVO_CODESIGN_IDENTITY" "$DMG" \
      || fail "codesign failed for $DMG"
    if [[ -n "${OLYVO_NOTARY_PROFILE:-}" ]]; then
      note "submitting $DMG for notarization (profile ${OLYVO_NOTARY_PROFILE})…"
      xcrun notarytool submit "$DMG" --keychain-profile "${OLYVO_NOTARY_PROFILE}" --wait \
        || fail "notarization failed for $DMG"
      xcrun stapler staple "$DMG" || fail "stapling failed for $DMG"
    fi
    note "dmg: $DMG (signed)"
  else
    note "dmg: $DMG (unsigned — Gatekeeper will block it on another Mac)"
  fi
  note "sha256: $(cut -d' ' -f1 "$DMG.sha256")"
  note "dmg mount + drag-to-/Applications is a HUMAN step and is NOT verified by this script"
fi

# --- in-app update archive ------------------------------------------------
# Build this after signing/notarization so the app inside the zip is the final
# stapled bundle. The release manifest builder signs the zip's SHA-256.
if [[ "${OLYVO_BUILD_UPDATE_ZIP:-0}" == "1" ]]; then
  UPDATE_ZIP="$OUT_DIR/$APP_NAME-$VERSION-$ARCH-update.zip"
  rm -f "$UPDATE_ZIP" "$UPDATE_ZIP.sha256"
  ditto -c -k --keepParent "$APP" "$UPDATE_ZIP" || fail "could not build the update archive $UPDATE_ZIP"
  shasum -a 256 "$UPDATE_ZIP" > "$UPDATE_ZIP.sha256" || fail "could not checksum $UPDATE_ZIP"
  note "update zip: $UPDATE_ZIP"
  note "update sha256: $(cut -d' ' -f1 "$UPDATE_ZIP.sha256")"
fi

print_size_summary

note "GUI launch (double-click / multi-view / IME) is a HUMAN step and is NOT verified by this script"
