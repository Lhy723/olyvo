#!/usr/bin/env bash
# Builds AppIcon.icns from icon.svg using only macOS system tools.
#
#   ./assets/icon/build_icns.sh            # writes assets/icon/AppIcon.icns
#
# The artwork here is a placeholder: replace icon.svg after the brand decision
# and re-run. Nothing in this script reaches the network or a credential.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SVG="$HERE/icon.svg"
OUT="$HERE/AppIcon.icns"
[[ -f "$SVG" ]] || { echo "build_icns: missing $SVG" >&2; exit 1; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/olyvo-icon.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
ICONSET="$WORK/AppIcon.iconset"
mkdir -p "$ICONSET"

# sips rasterises SVG with the alpha channel intact, so one master is enough.
BASE="$WORK/base.png"
/usr/bin/sips -s format png -Z 1024 "$SVG" --out "$BASE" >/dev/null
for size in 16 32 128 256 512; do
  /usr/bin/sips -z "$size" "$size" "$BASE" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
  # Keep Retina representations through 256px. Larger @2x rasterisations add
  # hundreds of KB without improving the sizes macOS actually requests for the
  # app icon, and pushed the generated icns above the V4 350 KB budget.
  if [ "$size" -le 128 ]; then
    doubled=$((size * 2))
    /usr/bin/sips -z "$doubled" "$doubled" "$BASE" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
  fi
done

/usr/bin/iconutil -c icns "$ICONSET" -o "$OUT"
echo "build_icns: wrote $OUT"
