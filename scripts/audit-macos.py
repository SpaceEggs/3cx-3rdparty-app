"""Reject unexpected paths, links, source maps and credential material."""
from pathlib import Path
import json
import re
import sys

def require(condition):
    if not condition:
        raise SystemExit("Bundle security audit failed")

root = Path(sys.argv[1]) / "Contents"
mode = sys.argv[2]
require(mode in ("gui", "host", "embedded"))
binary = "softphone-desktop-host" if mode == "host" else "Softphone"
allowed = {"Info.plist", "MacOS/" + binary, "Resources/app.bundle.js", "Resources/nsh.json"}
if mode == "gui":
    allowed.add("MacOS/SoftphoneAppKit")
    allowed.update("Resources/nsh/" + item for item in ("bundle.nshc", "app.json", "capabilities.json"))
    allowed.add("Helpers/SoftphoneNotify.app/Contents/Info.plist")
    allowed.add("Helpers/SoftphoneNotify.app/Contents/MacOS/SoftphoneNotify")
if "--signed" in sys.argv:
    allowed.add("_CodeSignature/CodeResources")
    if mode == "gui":
        allowed.add("Helpers/SoftphoneNotify.app/Contents/_CodeSignature/CodeResources")
dirs = {str(parent) for p in allowed for parent in Path(p).parents if str(parent) != "."}
require(not root.parent.is_symlink() and list(root.parent.iterdir()) == [root] and not root.is_symlink())
actual = set()
for file in root.rglob("*"):
    name = str(file.relative_to(root))
    require(not file.is_symlink())
    if file.is_dir():
        require(name in dirs)
        continue
    require(file.is_file() and name in allowed)
    actual.add(name)
    data = file.read_bytes()
    require(not re.search(rb"-----BEGIN [A-Z0-9 ]*(?:PRIVATE KEY|CERTIFICATE)-----|<(?:AuthPass|AuthID|TunnelPass|ProvLink)\b|<tconfig[ >]|sbc\.conf|FAKE_(?:AUTH|TUNNEL)|--test-vault-file|jsx-dev-runtime|dev[-_]loader|/Users/(?!runner/)|/Volumes/Dev/", data, re.I))
    if name.endswith((".js",".json",".plist")):
        require(not re.search(rb"sourceMappingURL|\.3cxconfig\b|\.pem\b|\.key\b|\.test\.|\bws://|\bhttps?://localhost", data, re.I))
require(actual == allowed)
if mode == "gui":
    capabilities=json.loads((root / "Resources/nsh/capabilities.json").read_text())
    require(isinstance(capabilities.get("windows"), dict) or capabilities.get("windows") is True)
    require(capabilities.get("application") is True and capabilities.get("statusBar") is True and capabilities.get("notifications") is True)
    require(capabilities["process"]["execute"] == ["Softphone"])
    require(not capabilities["fs"]["read"] and not capabilities["fs"]["write"])
    require(not capabilities["network"]["hosts"])
