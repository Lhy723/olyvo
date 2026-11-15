#!/usr/bin/env bash
# Build, bundle and sign the OAuth spike. It never prints credentials.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
cd "$ROOT"

PROFILE="${OLYVO_PROVISIONING_PROFILE:-}"
PROFILE_DIR="$ROOT/target/oauth-spike/profile"
APP="$ROOT/target/oauth-spike/OlyvoOAuthSpike.app"
ENTITLEMENTS="$ROOT/apps/oauth-spike/oauth-spike.entitlements"

IDENTITY="${OLYVO_SIGN_IDENTITY:-}"
if [[ -z "$IDENTITY" ]]; then
    IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null \
        | sed -n 's/.*"\(.*\)"/\1/p' \
        | head -1)"
fi

if [[ "${1:-}" == "--release" ]]; then
    cargo build --release -p olyvo-oauth-spike
    BINARY="$ROOT/target/release/olyvo-oauth-spike"
else
    cargo build -p olyvo-oauth-spike
    BINARY="$ROOT/target/debug/olyvo-oauth-spike"
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BINARY" "$APP/Contents/MacOS/olyvo-oauth-spike"
cp "$ROOT/apps/oauth-spike/Info.plist" "$APP/Contents/Info.plist"

if [[ -n "$PROFILE" ]]; then
    if [[ ! -f "$PROFILE" ]]; then
        echo "signing: BLOCKED provisioning profile not found: $PROFILE" >&2
        exit 2
    fi
    if [[ -z "$IDENTITY" ]]; then
        echo "signing: BLOCKED no code-signing identity is available" >&2
        exit 2
    fi
    TEAM_ID="$(security find-certificate -c "$IDENTITY" -p \
        | /usr/bin/openssl x509 -noout -subject -nameopt multiline \
        | awk -F'= ' '/organizationalUnitName/{print $2; exit}')"
    if [[ -z "$TEAM_ID" ]]; then
        echo "signing: BLOCKED could not read the team id from the signing identity" >&2
        exit 2
    fi
    mkdir -p "$PROFILE_DIR"
    sed "s/TEAM_ID/$TEAM_ID/g" "$ENTITLEMENTS" > "$PROFILE_DIR/entitlements.plist"
    cp "$PROFILE" "$APP/Contents/embedded.provisionprofile"
    codesign --force --sign "$IDENTITY" \
        --entitlements "$PROFILE_DIR/entitlements.plist" \
        "$APP"
    codesign --verify --strict "$APP"
    echo "signing: PASS identity=\"$IDENTITY\" team=$TEAM_ID profile=$(basename "$PROFILE")"
    echo "signing: the profile must authorize keychain-access-groups $TEAM_ID.com.olyvo.oauthspike"
elif [[ -n "$IDENTITY" ]]; then
    codesign --force --sign "$IDENTITY" "$APP"
    codesign --verify --strict "$APP"
    echo "signing: PARTIAL identity=\"$IDENTITY\""
    echo "signing: BLOCKED data-protection Keychain entitlement (no provisioning profile)."
    echo "signing: set OLYVO_PROVISIONING_PROFILE=/path/to/profile and rebuild to test the roundtrip."
else
    codesign --force --sign - "$APP"
    codesign --verify --strict "$APP"
    echo "signing: BLOCKED no code-signing identity (ad-hoc signature only)."
    echo "signing: install an Apple Development or Developer ID identity, then rebuild."
fi

echo "bundle: $APP"
echo "run:    \"$APP/Contents/MacOS/olyvo-oauth-spike\" all"
