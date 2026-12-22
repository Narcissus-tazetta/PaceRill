#!/bin/bash
# Assembles and signs PaceRill.app with the daemon inside (does not install anything).
#   dist/public/build-app.sh          local build: version from pacerill-app/package/Info.plist, no updates,
#                                     the bundled daemon is unsigned (an installed daemon never takes it)
#   dist/public/build-app.sh X.Y.Z    release build: stamps the version, adds Sparkle's feed and public key,
#                                     signs the bundled daemon's manifest with the Sparkle key
# Environment:
#   ARCH_MODE               universal (default) | native
#   APP_PATH                output .app (default dist/public/out/PaceRill.app)
#   PACERILLD_BIN           use this pacerilld instead of building one (it must match ARCH_MODE, and for a
#                           release it must have been built with PACERILL_UPDATE_PUBLIC_KEY set)
#   PACERILL_REPORT_URL     usage data server compiled into the daemon (default: the production Worker);
#                           local tests point it at `wrangler dev`
#   SPARKLE_FEED_URL        release feed (default: docs/appcast.xml on main)
#   SPARKLE_PUBLIC_KEY      public key to embed (default: dist/public/sparkle-public-key.txt)
#   SPARKLE_PRIVATE_ED_KEY  private key text (CI); otherwise SPARKLE_ED_KEY_FILE, otherwise the keychain
#                           account "pacerill"
#   SPARKLE_ED_KEY_FILE     private key file, for local tests with a throwaway key
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
pkg="$repo/pacerill-app"

VERSION="${1:-}"
ARCH_MODE="${ARCH_MODE:-universal}"
APP="${APP_PATH:-$here/out/PaceRill.app}"
FEED_URL="${SPARKLE_FEED_URL:-https://raw.githubusercontent.com/Narcissus-tazetta/PaceRill/main/docs/appcast.xml}"

case "$ARCH_MODE" in
universal) SWIFT_ARCH=(--arch arm64 --arch x86_64) RUST_TARGETS=(aarch64-apple-darwin x86_64-apple-darwin) EXPECTED="x86_64 arm64" ;;
native) SWIFT_ARCH=() RUST_TARGETS=() EXPECTED="$(uname -m)" ;;
*)
  echo "ARCH_MODE must be universal or native: $ARCH_MODE" >&2
  exit 1
  ;;
esac

if [[ -n "$VERSION" ]]; then
  BUILD_NUMBER="$(bash "$here/derive_build_number.sh" "$VERSION")"
  PUBLIC_KEY="${SPARKLE_PUBLIC_KEY:-$(tr -d '[:space:]' < "$here/sparkle-public-key.txt")}"
  # Compiled into the daemon, which checks the next app's bundled daemon with it (self-update).
  export PACERILL_UPDATE_PUBLIC_KEY="$PUBLIC_KEY"
fi

swift build --package-path "$pkg" -c release ${SWIFT_ARCH[@]+"${SWIFT_ARCH[@]}"} --product PaceRill
BIN="$(swift build --package-path "$pkg" -c release ${SWIFT_ARCH[@]+"${SWIFT_ARCH[@]}"} --show-bin-path)"
ACTUAL="$(lipo -archs "$BIN/PaceRill")"
[[ "$ACTUAL" == "$EXPECTED" ]] || { echo "PaceRill is '$ACTUAL', expected '$EXPECTED'" >&2; exit 1; }

# The daemon builds in its own target directory so that it never waits on, or disturbs, a cargo
# build of pacerilld that is going on in target/ at the same time.
DAEMON="${PACERILLD_BIN:-}"
if [[ -z "$DAEMON" ]]; then
  # No MACOSX_DEPLOYMENT_TARGET: with Xcode 27.2 it also reaches the host proc-macro dylibs, which
  # then fail to load ("mis-aligned LINKEDIT string pool"). The default minimum runs on macOS 26.
  export CARGO_TARGET_DIR="$repo/target/public"
  if [[ "$ARCH_MODE" == universal ]]; then
    for t in "${RUST_TARGETS[@]}"; do
      (cd "$repo" && cargo build --release --locked -p pacerilld --target "$t")
    done
    DAEMON="$CARGO_TARGET_DIR/pacerilld-universal"
    lipo -create "$CARGO_TARGET_DIR/aarch64-apple-darwin/release/pacerilld" \
      "$CARGO_TARGET_DIR/x86_64-apple-darwin/release/pacerilld" -output "$DAEMON"
  else
    (cd "$repo" && cargo build --release --locked -p pacerilld)
    DAEMON="$CARGO_TARGET_DIR/release/pacerilld"
  fi
fi
[[ "$(lipo -archs "$DAEMON")" == "$EXPECTED" ]] || { echo "$DAEMON is '$(lipo -archs "$DAEMON")', expected '$EXPECTED'" >&2; exit 1; }
DAEMON_VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo/pacerilld/Cargo.toml" | head -1)"

SPARKLE_FRAMEWORK="$pkg/.build/artifacts/sparkle/Sparkle/Sparkle.xcframework/macos-arm64_x86_64/Sparkle.framework"
[[ -d "$SPARKLE_FRAMEWORK" ]] || { echo "Sparkle.framework not found: $SPARKLE_FRAMEWORK" >&2; exit 1; }
[[ -d "$BIN/PaceRill_PaceRillCore.bundle" ]] || { echo "resource bundle not found in $BIN" >&2; exit 1; }

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Frameworks" "$APP/Contents/Resources"
cp "$BIN/PaceRill" "$APP/Contents/MacOS/PaceRill"
cp -R "$BIN/PaceRill_PaceRillCore.bundle" "$APP/Contents/Resources/"
cp -R "$SPARKLE_FRAMEWORK" "$APP/Contents/Frameworks/"
cp "$pkg/package/Info.plist" "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"
# What the installer puts in place, and the uninstaller the menu runs.
cp "$repo/pacerilld/launchd/com.pacerill.pacerilld.plist" "$pkg/package/com.pacerill.ui.plist" "$here/uninstall.sh" \
  "$APP/Contents/Resources/"
cp "$DAEMON" "$APP/Contents/Resources/pacerilld"
chmod 755 "$APP/Contents/Resources/pacerilld"

# SwiftPM's rpath only looks next to the executable; this must happen before signing.
if ! otool -l "$APP/Contents/MacOS/PaceRill" | grep -q "@executable_path/../Frameworks"; then
  install_name_tool -add_rpath "@executable_path/../Frameworks" "$APP/Contents/MacOS/PaceRill"
fi

PB=/usr/libexec/PlistBuddy
PLIST="$APP/Contents/Info.plist"
if [[ -n "$VERSION" ]]; then
  "$PB" -c "Set :CFBundleShortVersionString $VERSION" "$PLIST"
  "$PB" -c "Set :CFBundleVersion $BUILD_NUMBER" "$PLIST"
  "$PB" -c "Add :SUFeedURL string $FEED_URL" "$PLIST"
  "$PB" -c "Add :SUPublicEDKey string $PUBLIC_KEY" "$PLIST"
  # A default only: Sparkle's permission prompt shows its box ticked, and a value the user
  # has already saved wins.
  "$PB" -c "Add :SUAutomaticallyUpdate bool true" "$PLIST"
fi

# Ad-hoc signatures, inside out (no --deep on the app). Sparkle carries XPC services and
# Updater.app, so only the framework is signed with --deep. The daemon is signed before its hash
# goes into the manifest.
codesign --force --deep --sign - "$APP/Contents/Frameworks/Sparkle.framework"
codesign --force --sign - --identifier com.pacerill.pacerilld "$APP/Contents/Resources/pacerilld"
SHA="$(shasum -a 256 "$APP/Contents/Resources/pacerilld" | cut -d' ' -f1)"
printf '{"version":"%s","sha256":"%s"}\n' "$DAEMON_VERSION" "$SHA" > "$APP/Contents/Resources/pacerilld.manifest"
if [[ -n "$VERSION" ]]; then
  SIGN="$pkg/.build/artifacts/sparkle/Sparkle/bin/sign_update"
  MANIFEST="$APP/Contents/Resources/pacerilld.manifest"
  # The daemon checks this signature with the public key compiled into it, never with the app's
  # Info.plist: the app belongs to the user, the daemon runs as root.
  if [[ -n "${SPARKLE_PRIVATE_ED_KEY:-}" ]]; then
    printf '%s' "$SPARKLE_PRIVATE_ED_KEY" | "$SIGN" --ed-key-file - -p "$MANIFEST" > "$MANIFEST.sig"
  elif [[ -n "${SPARKLE_ED_KEY_FILE:-}" ]]; then
    "$SIGN" --ed-key-file "$SPARKLE_ED_KEY_FILE" -p "$MANIFEST" > "$MANIFEST.sig"
  else
    "$SIGN" --account pacerill -p "$MANIFEST" > "$MANIFEST.sig"
  fi
fi
codesign --force --sign - "$APP"
codesign --verify --deep --strict "$APP"

echo "built $APP (${VERSION:-local build}, daemon $DAEMON_VERSION, $ACTUAL)"
