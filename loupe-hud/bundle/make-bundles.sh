#!/bin/bash
# Assemble LoupeHUD.app and "Loupe Launcher.app" from the Rust helpers
# (loupe-hud's two binaries, cross built for aarch64-apple-darwin on the
# iMac), laid out as Xcode lays out the Swift helpers (helpers/project.yml,
# helpers/Helpers.xcodeproj), with no macOS tool: this runs on Linux.
#
#   loupe-hud/bundle/make-bundles.sh <binaries folder> <output folder>
#
# <binaries folder> holds `loupe-hud` and `loupe-launcher` (for example
# /data/loupe-try/bin-<commit>); each must be a 64-bit arm64 Mach-O. The two
# bundles are written into <output folder>, replacing any there. A bundle
# whose binary is missing is skipped with a message, its copy from an
# earlier run is removed (so the folder never holds a bundle older than
# the binaries folder), and the script exits 3 after making the other, so a
# partial run cannot pass for a whole one.
#
# What each bundle holds, and where it comes from:
#
#   LoupeHUD.app/Contents/
#     Info.plist        loupe-hud/bundle/hud/Info.plist: the Swift helper's
#                       LoupeHUD/Resources/Info.plist with the build settings
#                       filled in (com.bbdaniels.loupe.hud) and the
#                       CFBundleIconFile key actool adds for
#                       ASSETCATALOG_COMPILER_APPICON_NAME = AppIcon.
#                       Like the Swift file it has no CFBundleExecutable, so
#                       macOS takes the executable named after the bundle.
#     PkgInfo           "APPL????", as Xcode writes it.
#     MacOS/LoupeHUD    the `loupe-hud` binary.
#     Resources/        the asset catalog's images as plain PNG files
#                       (<asset>.png, <asset>@2x.png, <asset>@3x.png, which
#                       loupe-hud/src/assets.rs reads), the app icon as
#                       AppIcon.icns (the appiconset's PNGs, unchanged, in
#                       an icns container), and the three scripts Xcode
#                       copies (hud-slack-mcp.py, ntfy-notify.sh,
#                       permission-watcher.sh). There is no Assets.car:
#                       Linux has no asset catalog compiler.
#
#   Loupe Launcher.app/Contents/
#     Info.plist        loupe-hud/bundle/launcher/Info.plist: the Swift
#                       helper's LoupeLauncher/Info.plist with the build
#                       settings filled in. The Launcher has no asset
#                       catalog, so no icon key and no Resources.
#     PkgInfo           "APPL????".
#     MacOS/Loupe Launcher   the `loupe-launcher` binary.
#
# Signing is not done here and must not be: it is done by Ben on the
# MacBook with the "Loupe Dev" certificate, whose key no agent may read.
# The signing step will need, as loupe-build.sh's nest_hud and
# nest_launcher do (a bundle signed in a scratch folder under its own
# name, then moved whole into Loupe.app):
#   codesign --force --options runtime --timestamp=none \
#     --entitlements loupe-hud/bundle/hud/LoupeHUD.entitlements \
#     --sign "Loupe Dev" LoupeHUD.app
#   codesign --force --options runtime --timestamp=none \
#     --sign "Loupe Dev" "Loupe Launcher.app"          # no entitlements
#   codesign --verify --strict on each;
# then each moved into Loupe.app/Contents/Helpers/ (LoupeHUD.app and
# "Loupe Launcher.app"), Loupe's own binaries and the outer Loupe.app signed
# after them (sign_loupe), and each helper's designated requirement checked
# against the installed copy's (verify), so its permission grants carry
# over: they do only while the bundle id and the certificate are the same.
# The keychain is unlocked only in a window of the gate's tmux, not over
# ssh (loupe-build.sh's header).
#
# Checked on the iMac (2026-12-26): `cargo test -p loupe-hud` runs this on
# made-up binaries and checks the layout and every property list
# (tests/make_bundles.rs); the documented run on real binaries, both cross
# built (debug) for aarch64-apple-darwin at 5051d02ba, so the HUD binary
# holds slice B1's loader of Contents/Resources (it names LoupeLogo, which
# the earlier bin-46befa2b8 binary does not), is
#   loupe-hud/bundle/make-bundles.sh /data/loupe-try/bin-5051d02ba /tmp/loupe-bundles
#   python3 -I -c 'import plistlib,sys; [plistlib.load(open(p,"rb")) for p in sys.argv[1:]]' \
#     /tmp/loupe-bundles/*.app/Contents/Info.plist
# which exits 0 and makes both bundles: Info.plists of 18 and 12 keys,
# entitlements of 4, both executables Mach-O arm64, the HUD's a byte copy
# of the binary, and 14 files in its Resources. Rerun into the same output
# folder from a binaries folder holding loupe-hud alone, it exits 3 and
# leaves LoupeHUD.app alone, the earlier Loupe Launcher.app removed.
# What a Mac alone can show is unproven here: that LaunchServices reads the
# bundles as the Swift ones (the agent app, the loupe: scheme, the
# .loupeedit type), that NSImage loads the PNG files at each scale, that
# Finder shows the icns, and that the signed bundles keep their grants.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <binaries folder> <output folder>" >&2
  exit 2
fi
BIN=$1
OUT=$2
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
HELPERS=$(cd "$HERE/../../helpers" && pwd)
HUD_RESOURCES=$HELPERS/LoupeHUD/Resources
CATALOG=$HUD_RESOURCES/Assets.xcassets
# The files Xcode copies into LoupeHUD's Resources besides the catalog
# (Helpers.xcodeproj, the LoupeHUD target's Resources phase).
HUD_SCRIPTS=(hud-slack-mcp.py ntfy-notify.sh permission-watcher.sh)

[[ -d $BIN ]] || { echo "No binaries folder $BIN." >&2; exit 2; }
mkdir -p "$OUT"

# Whether $1 is a 64-bit Mach-O for arm64: magic cf fa ed fe, then CPU type
# 0x0100000c, both little endian.
is_arm64_macho() {
  [[ $(od -An -tx1 -N8 "$1" | tr -d ' \n') == cffaedfe0c000001 ]]
}

# Make the bundle $1 (a name ending in .app) in $OUT with the binary $2 as
# Contents/MacOS/$3 and the Info.plist $4. Echoes nothing; fails on a
# binary that is not arm64.
make_app() {
  local app=$OUT/$1 binary=$2 exe=$3 info=$4
  if ! is_arm64_macho "$binary"; then
    echo "$binary is not an arm64 Mach-O binary." >&2
    exit 1
  fi
  rm -rf "$app"
  mkdir -p "$app/Contents/MacOS"
  cp "$info" "$app/Contents/Info.plist"
  printf 'APPL????' > "$app/Contents/PkgInfo"
  cp "$binary" "$app/Contents/MacOS/$exe"
  chmod 755 "$app/Contents/MacOS/$exe"
}

# The asset catalog's images into the Resources folder $1, by its
# Contents.json files: an imageset's file at scale s becomes
# <set name>.png at 1x and <set name>@<s>.png otherwise; the appiconset
# becomes AppIcon.icns. Any other kind of set, or an image that is not PNG,
# cannot be copied as a plain file and stops the build.
copy_images() {
  python3 -I - "$CATALOG" "$1" <<'PY'
import json, os, shutil, struct, sys

catalog, resources = sys.argv[1:3]
ICNS_TYPES = {  # (points, scale) to the icns element holding a PNG
    (16, 1): b"icp4", (16, 2): b"ic11", (32, 1): b"icp5", (32, 2): b"ic12",
    (128, 1): b"ic07", (128, 2): b"ic13", (256, 1): b"ic08", (256, 2): b"ic14",
    (512, 1): b"ic09", (512, 2): b"ic10",
}

def png_size(path):
    with open(path, "rb") as f:
        head = f.read(24)
    if head[:8] != b"\x89PNG\r\n\x1a\n" or head[12:16] != b"IHDR":
        sys.exit(f"{path} is not a PNG, so it cannot be copied as a plain file.")
    return struct.unpack(">II", head[16:24])

for entry in sorted(os.listdir(catalog)):
    folder = os.path.join(catalog, entry)
    if not os.path.isdir(folder):
        continue
    name, kind = os.path.splitext(entry)
    with open(os.path.join(folder, "Contents.json")) as f:
        images = [i for i in json.load(f).get("images", []) if "filename" in i]
    if kind == ".imageset":
        for image in images:
            source = os.path.join(folder, image["filename"])
            png_size(source)
            scale = image.get("scale", "1x")
            target = name + ("" if scale == "1x" else "@" + scale) + ".png"
            shutil.copyfile(source, os.path.join(resources, target))
    elif kind == ".appiconset":
        elements, seen = b"", set()
        for image in images:
            points = int(image["size"].split("x")[0])
            scale = int(image["scale"].rstrip("x"))
            source = os.path.join(folder, image["filename"])
            if png_size(source) != (points * scale, points * scale):
                sys.exit(f"{source} is not {points * scale} pixels square.")
            kind4 = ICNS_TYPES[(points, scale)]
            if kind4 in seen:
                continue
            seen.add(kind4)
            with open(source, "rb") as f:
                data = f.read()
            elements += kind4 + struct.pack(">I", 8 + len(data)) + data
        with open(os.path.join(resources, name + ".icns"), "wb") as f:
            f.write(b"icns" + struct.pack(">I", 8 + len(elements)) + elements)
    else:
        sys.exit(f"{entry} is a {kind} set, which cannot be copied as a plain file.")
PY
}

skipped=0

if [[ -f $BIN/loupe-hud ]]; then
  make_app LoupeHUD.app "$BIN/loupe-hud" LoupeHUD "$HERE/hud/Info.plist"
  resources=$OUT/LoupeHUD.app/Contents/Resources
  mkdir -p "$resources"
  copy_images "$resources"
  for script in "${HUD_SCRIPTS[@]}"; do
    cp "$HUD_RESOURCES/$script" "$resources/$script"
  done
else
  echo "Skipped LoupeHUD.app: there is no loupe-hud in $BIN." >&2
  rm -rf "$OUT/LoupeHUD.app"
  skipped=1
fi

if [[ -f $BIN/loupe-launcher ]]; then
  make_app "Loupe Launcher.app" "$BIN/loupe-launcher" "Loupe Launcher" "$HERE/launcher/Info.plist"
else
  echo "Skipped Loupe Launcher.app: there is no loupe-launcher in $BIN." >&2
  rm -rf "$OUT/Loupe Launcher.app"
  skipped=1
fi

# Every property list written must parse.
python3 -I - "$OUT" <<'PY'
import glob, plistlib, sys
for path in glob.glob(sys.argv[1] + "/*.app/Contents/Info.plist"):
    with open(path, "rb") as f:
        plistlib.load(f)
PY

echo "Unsigned bundles in $OUT; sign them on the MacBook (this script's header)."
exit $(( skipped ? 3 : 0 ))
