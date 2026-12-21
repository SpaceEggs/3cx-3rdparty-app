#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

# --- configuration -----------------------------------------------------------
APP_SRC="${APP_SRC:-$ROOT/dist/login/Softphone.app}"
VOLNAME="Softphone"
OUT="${OUT:-$ROOT/dist/Softphone.dmg}"

if [[ ! -d "$APP_SRC" ]]; then
    echo "App bundle not found: $APP_SRC" >&2
    echo "Run ./scripts/package-macos.sh --gui first." >&2
    exit 2
fi

# --- staging -----------------------------------------------------------------
STAGE="$(mktemp -d "$ROOT/dist/.dmg-stage.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT

cp -R "$APP_SRC" "$STAGE/Softphone.app"
ln -s /Applications "$STAGE/Applications"

# Remove any stray .DS_Store so the window layout is deterministic.
find "$STAGE" -name '.DS_Store' -delete

# --- create (compressed, read-only) ------------------------------------------
mkdir -p "$(dirname "$OUT")"
OUT_ABS="$(cd "$(dirname "$OUT")" && pwd -P)/$(basename "$OUT")"
rm -f "$OUT_ABS"

echo "Creating DMG: $OUT_ABS"
hdiutil create \
    -volname "$VOLNAME" \
    -srcfolder "$STAGE" \
    -ov \
    -format UDZO \
    -imagekey zlib-level=9 \
    "$OUT_ABS"

# --- optional window layout via AppleScript -----------------------------------
# Best-effort: mount, set icon positions and window size, then detach.
# Skipped silently when Finder automation is unavailable (headless CI).
if [[ "${DMG_LAYOUT:-1}" == "1" ]] && command -v osascript >/dev/null; then
    MOUNT="$(mktemp -d "$ROOT/dist/.dmg-mount.XXXXXX")"
    trap 'hdiutil detach "$MOUNT" -quiet 2>/dev/null || true; rm -rf "$STAGE" "$MOUNT"' EXIT
    if hdiutil attach "$OUT_ABS" -nobrowse -readwrite -mountpoint "$MOUNT" -quiet; then
        osascript >/dev/null 2>&1 <<OSA || true
tell application "Finder"
    set dmg to disk "$VOLNAME"
    open dmg
    set toolbar visible of the Finder window of dmg to false
    set statusbar visible of the Finder window of dmg to false
    set bounds of the Finder window of dmg to {100, 100, 640, 460}
    set viewOptions to the icon view options of the Finder window of dmg
    set arrangement of viewOptions to not arranged
    set icon size of viewOptions to 96
    set position of item "Softphone.app" of dmg to {140, 160}
    set position of item "Applications" of dmg to {400, 160}
    close the Finder window of dmg
end tell
OSA
        hdiutil detach "$MOUNT" -quiet || true
    fi
fi

echo "Done: $OUT_ABS"
ls -lh "$OUT_ABS"
