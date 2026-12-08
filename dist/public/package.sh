#!/bin/bash
# Builds the release files into dist/public/out/:
#   PaceRill-update-vX.Y.Z.zip  the app with the daemon inside (Sparkle's update archive)
#   PaceRill.pkg                the installer (unsigned). The name has no version, so that
#                               releases/latest/download/PaceRill.pkg always points at the newest
#   uninstall.sh                the same uninstaller the app carries
#   dist/public/package.sh X.Y.Z
# ARCH_MODE, PACERILLD_BIN and the SPARKLE_* variables are passed on to build-app.sh.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
VERSION="${1:?version required (X.Y.Z)}"
OUT="$here/out"
ZIP="$OUT/PaceRill-update-v$VERSION.zip"
PKG="$OUT/PaceRill.pkg"

rm -rf "$OUT"
mkdir -p "$OUT/root/Applications" "$OUT/pkg"
APP_PATH="$OUT/root/Applications/PaceRill.app" "$here/build-app.sh" "$VERSION"
# Sparkle unpacks the archive and reads Info.plist inside, so the zip holds the folder itself.
ditto -c -k --sequesterRsrc --keepParent "$OUT/root/Applications/PaceRill.app" "$ZIP"

# Installer would otherwise put the app wherever it finds another copy with the same bundle id
# (a build in ~/Applications, say), and the scripts expect /Applications.
pkgbuild --analyze --root "$OUT/root" "$OUT/component.plist" > /dev/null
plutil -replace 0.BundleIsRelocatable -bool NO "$OUT/component.plist"
pkgbuild --root "$OUT/root" --component-plist "$OUT/component.plist" --scripts "$here/pkg/scripts" \
  --identifier com.pacerill.pkg --version "$VERSION" --install-location / \
  "$OUT/pkg/PaceRill-component.pkg"
sed -e "s|__VERSION__|$VERSION|" "$here/pkg/distribution.xml" > "$OUT/distribution.xml"
productbuild --distribution "$OUT/distribution.xml" --package-path "$OUT/pkg" \
  --resources "$here/pkg/resources" "$PKG"

cp "$here/uninstall.sh" "$OUT/uninstall.sh"
rm -rf "$OUT/root" "$OUT/pkg" "$OUT/component.plist" "$OUT/distribution.xml"
ls -lh "$ZIP" "$PKG" "$OUT/uninstall.sh"
