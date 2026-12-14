#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="/tmp/softphone-macos-dist"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out)
      [[ $# -ge 2 ]] || { echo "error: --out requires a directory" >&2; exit 2; }
      OUT_DIR="$2"
      shift 2
      ;;
    -h|--help)
      echo "Usage: $0 [--out DIR]"
      exit 0
      ;;
    *)
      echo "error: unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

APP_BUNDLE="$OUT_DIR/Softphone.app"
CONTENTS="$APP_BUNDLE/Contents"
MACOS_DIR="$CONTENTS/MacOS"
RESOURCES_DIR="$CONTENTS/Resources"

echo "[1/4] Building release softphone-desktop-host with macOS CoreAudio (offline)..."
(cd "$ROOT" && cargo build --offline --release -p softphone-desktop-runtime --features device-audio --bin softphone-desktop-host)

HOST_BIN=""
for candidate in \
  "$ROOT/target/release/softphone-desktop-host" \
  "${CARGO_TARGET_DIR:-}/release/softphone-desktop-host" \
  "$HOME/.cargo/targets/"*"/release/softphone-desktop-host"
do
  if [[ -n "$candidate" && -x "$candidate" ]]; then
    HOST_BIN="$candidate"
    break
  fi
done

if [[ -z "$HOST_BIN" ]]; then
  echo "error: compiled softphone-desktop-host binary not found" >&2
  exit 1
fi

echo "[2/4] Bundling NSH UI entry (app/App.tsx)..."
rm -rf "$APP_BUNDLE"
mkdir -p "$MACOS_DIR" "$RESOURCES_DIR"
(cd "$ROOT/app" && bun build ./App.tsx --outfile "$RESOURCES_DIR/app.bundle.js" --target browser --format esm --external nsh --minify)

echo "[3/4] Assembling allowlisted Softphone.app bundle..."
cp "$HOST_BIN" "$MACOS_DIR/softphone-desktop-host"
chmod 0755 "$MACOS_DIR/softphone-desktop-host"
cp "$ROOT/hosts/desktop/macos/Info.plist" "$CONTENTS/Info.plist"
cp "$ROOT/app/nsh.json" "$RESOURCES_DIR/nsh.json"

echo "[4/4] Running strict bundle security allowlist & denylist audit..."
# Allowlist: ONLY these exact relative paths may exist inside Softphone.app
EXPECTED_FILES="$(cat <<'EOF'
Contents/Info.plist
Contents/MacOS/softphone-desktop-host
Contents/Resources/app.bundle.js
Contents/Resources/nsh.json
EOF
)"
ACTUAL_FILES="$(cd "$APP_BUNDLE" && find . -type f | sed 's|^\./||' | sort)"

if [[ "$ACTUAL_FILES" != "$EXPECTED_FILES" ]]; then
  echo "SECURITY AUDIT FAILED: unexpected files inside bundle:" >&2
  diff -u <(printf '%s\n' "$EXPECTED_FILES") <(printf '%s\n' "$ACTUAL_FILES") >&2 || true
  exit 1
fi

# Denylist scan over all text resources (no private keys, provisioning XML, or test secrets)
for pattern in "BEGIN PRIVATE KEY" "BEGIN RSA PRIVATE KEY" "<TConfig" "<AuthPass>" "<TunnelPass>" "sbc.conf" "FAKE_AUTH_PASS"; do
  if grep -rn -- "$pattern" "$RESOURCES_DIR" "$CONTENTS/Info.plist" >/dev/null 2>&1; then
    echo "SECURITY AUDIT FAILED: forbidden pattern '$pattern' found in bundle" >&2
    exit 1
  fi
done

echo "SUCCESS: Packaged and audited $APP_BUNDLE"
ls -lh "$MACOS_DIR/softphone-desktop-host" "$RESOURCES_DIR/app.bundle.js" "$CONTENTS/Info.plist" "$RESOURCES_DIR/nsh.json"
