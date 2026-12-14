#!/bin/sh
set -eu
cd "$(dirname "$0")"
nsh test
nsh package --target macos -o ..
plutil -replace NSRequiresAquaSystemAppearance -bool YES ../GlassPhone.app/Contents/Info.plist
codesign --force --sign - ../GlassPhone.app
codesign --verify --deep --strict ../GlassPhone.app
