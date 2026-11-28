#!/bin/bash
# Builds the release files into dist/public/out/:
#   PaceRill-macos-vX.Y.Z.zip   the app with the daemon inside (Sparkle's archive, and what install.sh downloads)
#   install.sh                  the curl installer, with the zip's SHA-256 written in
#   uninstall.sh                the same uninstaller the app carries
#   dist/public/package.sh X.Y.Z
# ARCH_MODE, PACERILLD_BIN and the SPARKLE_* variables are passed on to build-app.sh.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
VERSION="${1:?version required (X.Y.Z)}"
OUT="$here/out"
ZIP="$OUT/PaceRill-macos-v$VERSION.zip"

rm -rf "$OUT"
mkdir -p "$OUT"
APP_PATH="$OUT/PaceRill.app" "$here/build-app.sh" "$VERSION"
# Sparkle unpacks the archive and reads Info.plist inside, so the zip holds the folder itself.
ditto -c -k --sequesterRsrc --keepParent "$OUT/PaceRill.app" "$ZIP"
SHA="$(shasum -a 256 "$ZIP" | cut -d' ' -f1)"
sed -e "s|__VERSION__|$VERSION|" -e "s|__SHA256__|$SHA|" "$here/install.sh.in" > "$OUT/install.sh"
cp "$here/uninstall.sh" "$OUT/uninstall.sh"
rm -rf "$OUT/PaceRill.app"
ls -lh "$ZIP" "$OUT/install.sh" "$OUT/uninstall.sh"
