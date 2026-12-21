#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/dist/macos"
MODE=host
while (($#)); do
    case "$1" in
        --out) [[ $# -ge 2 && -n "$2" ]] || exit 2; OUT="$2"; shift 2;;
        --gui) MODE=gui; shift;;
        --embedded) MODE=embedded; shift;;
        -h|--help) echo "Usage: $0 [--gui | --embedded] [--out DIR]"; exit 0;;
        *) echo "Invalid packaging option" >&2; exit 2;;
    esac
done
cd "$ROOT"
if command -v rustup >/dev/null; then
    export PATH="$(dirname "$(rustup which cargo)"):$PATH"
fi
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd -P)
STAGE=$(mktemp -d "$OUT/.stage.XXXXXX")
trap 'rm -rf "$STAGE"' EXIT
BUNDLE="$STAGE/Softphone.app"
MAC="$BUNDLE/Contents/MacOS"
RES="$BUNDLE/Contents/Resources"
mkdir -p "$MAC" "$RES"
export RUSTFLAGS="--remap-path-prefix=$HOME=/build/home --remap-path-prefix=$ROOT=/build/source"
export CARGO_PROFILE_RELEASE_STRIP=symbols
cp hosts/desktop/macos/Info.plist "$BUNDLE/Contents/Info.plist"
cp app/nsh.json "$RES/nsh.json"
xcrun swiftc scripts/macos-icon.swift -o "$STAGE/macos-icon"
make_icon() {
    local ICONSET="$STAGE/$1.iconset"
    mkdir -p "$ICONSET"
    "$STAGE/macos-icon" "$2" "$STAGE/$1.png"
    for size in 16 32 128 256 512; do
        for scale in 1 2; do
            pixels=$((size * scale))
            suffix=""
            if [[ $scale == 2 ]]; then suffix="@2x"; fi
            sips -z "$pixels" "$pixels" "$STAGE/$1.png" \
                --out "$ICONSET/icon_${size}x${size}${suffix}.png" >/dev/null
        done
    done
    iconutil -c icns "$ICONSET" -o "$RES/$1.icns"
}
make_icon Softphone --dark-logo
if [[ $MODE == gui ]]; then make_icon SoftphoneLight --light-logo; fi
if [[ $MODE == host ]]; then
    EXE=softphone-desktop-host
    export CARGO_TARGET_DIR="$ROOT/target"
    cargo build --locked --offline --release -p softphone-desktop-runtime --features device-audio --bin "$EXE"
    install -m755 "$CARGO_TARGET_DIR/release/$EXE" "$MAC/$EXE"
    (cd app && bun build ./App.tsx --outfile "$RES/app.bundle.js" --production --target browser --format esm --external nsh --external 'nsh/*' --minify)
else
    EXE=Softphone
    SHELL_DIR="$ROOT/hosts/desktop/macos/shell"
    if [[ $MODE == embedded ]]; then
        export CARGO_TARGET_DIR="$SHELL_DIR/embedded/target"
        cargo build --release --manifest-path "$SHELL_DIR/embedded/Cargo.toml"
    else
        export CARGO_TARGET_DIR="$SHELL_DIR/target"
        cargo build --release --locked --offline --manifest-path "$SHELL_DIR/Cargo.toml"
    fi
    RELEASE="$CARGO_TARGET_DIR/release"
    install -m755 "$RELEASE/Softphone" "$MAC/Softphone"
    cp "$RELEASE/gui/Contents/Resources/app.bundle.js" "$RES/"
    if [[ $MODE == gui ]]; then
        xcrun swiftc -swift-version 6 -parse-as-library -O -module-name SoftphoneLogin "$SHELL_DIR/Login.swift" -o "$MAC/SoftphoneLogin"
        xcrun swiftc -O -module-name SoftphoneMedia "$SHELL_DIR/MediaPlayer.swift" -o "$MAC/SoftphoneMedia"
        install -m755 "$RELEASE/gui/Contents/MacOS/SoftphoneAppKit" "$MAC/SoftphoneAppKit"
        mkdir -p "$RES/nsh"
        for resource in app.json bundle.nshc capabilities.json; do
            cp "$RELEASE/gui/Contents/Resources/nsh/$resource" "$RES/nsh/"
        done
        codesign --verify "$MAC/SoftphoneAppKit"
    fi
    "$MAC/Softphone" --check
fi
plutil -replace CFBundleExecutable -string "$EXE" "$BUNDLE/Contents/Info.plist"
plutil -lint "$BUNDLE/Contents/Info.plist"
python3 "$ROOT/scripts/audit-macos.py" "$BUNDLE" "$MODE"
BUNDLE_ID=$(plutil -extract CFBundleIdentifier raw "$BUNDLE/Contents/Info.plist")
# Reuse a local development identity when present so macOS TCC grants
# (microphone, etc.) survive rebuilds; allow explicit override or ad-hoc.
IDENTITY="${CODESIGN_IDENTITY:-}"
if [[ -z "$IDENTITY" ]]; then
    if [[ $MODE != host ]]; then
        IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null | awk -F'"' '/Apple Development:/{print $2; exit}')"
    fi
    IDENTITY="${IDENTITY:--}"
fi
if [[ $MODE == gui ]]; then
    codesign --force --sign "$IDENTITY" "$MAC/SoftphoneLogin"
    codesign --force --sign "$IDENTITY" "$MAC/SoftphoneMedia"
    codesign --force --sign "$IDENTITY" --identifier "$BUNDLE_ID" "$MAC/SoftphoneAppKit"
fi
codesign --force --sign "$IDENTITY" "$BUNDLE"
codesign --verify --deep --strict "$BUNDLE"
python3 "$ROOT/scripts/audit-macos.py" "$BUNDLE" "$MODE" --signed
if [[ -e "$OUT/Softphone.app" ]]; then mv "$OUT/Softphone.app" "$STAGE/previous.app"; fi
if ! mv "$BUNDLE" "$OUT/Softphone.app"; then
    if [[ -d "$STAGE/previous.app" ]]; then mv "$STAGE/previous.app" "$OUT/Softphone.app"; fi
    exit 1
fi
echo "Packaged and audited Softphone.app ($MODE)"
