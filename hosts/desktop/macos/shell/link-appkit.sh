#!/usr/bin/env bash
set -euo pipefail
kit=$1
out=$2
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
xcrun clang -arch arm64 -mmacosx-version-min=14.0 -fobjc-arc -O2 -c DockIcon.m -o "$stage/DockIcon.o"
# Use the NSH release link kit with the local SDK for the AppKit observer.
sed -e 's|${KIT}/sdk|'"$(xcrun --show-sdk-path)"'|g' -e 's|${KIT}|'"$kit"'|g' \
    -e 's/"11.0"/"14.0"/' "$kit/link.rsp" > "$stage/link.rsp"
xcrun ld @"$stage/link.rsp" "$stage/DockIcon.o" -o "$out"
