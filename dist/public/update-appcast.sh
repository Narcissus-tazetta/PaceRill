#!/bin/bash
# Signs the release zip with Sparkle's EdDSA key and adds it to docs/appcast.xml (Sparkle's generate_appcast).
#   dist/public/update-appcast.sh X.Y.Z
# The key comes from SPARKLE_PRIVATE_ED_KEY (CI), SPARKLE_ED_KEY_FILE (local tests) or the keychain
# account "pacerill". release-notes/vX.Y.Z.md is embedded in the update dialog.
# DOWNLOAD_URL_PREFIX and APPCAST_PATH point the feed at a local HTTP server for testing.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
VERSION="${1:?version required (X.Y.Z)}"
TOOL="$repo/pacerill-app/.build/artifacts/sparkle/Sparkle/bin/generate_appcast"
ZIP="$here/out/PaceRill-update-v$VERSION.zip"
NOTES="$repo/release-notes/v$VERSION.md"
APPCAST="${APPCAST_PATH:-$repo/docs/appcast.xml}"
REPO_URL="https://github.com/Narcissus-tazetta/PaceRill"
PREFIX="${DOWNLOAD_URL_PREFIX:-$REPO_URL/releases/download/v$VERSION/}"

for f in "$TOOL" "$ZIP" "$NOTES"; do
  [[ -e "$f" ]] || { echo "not found: $f" >&2; exit 1; }
done

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
cp "$ZIP" "$STAGE/"
# generate_appcast takes a same-named file with another extension as that archive's release notes.
cp "$NOTES" "$STAGE/PaceRill-update-v$VERSION.md"
# An existing appcast keeps its items; the new one is added.
[[ -f "$APPCAST" ]] && cp "$APPCAST" "$STAGE/appcast.xml"

ARGS=(--download-url-prefix "$PREFIX" --embed-release-notes --link "$REPO_URL" -o "$STAGE/appcast.xml")
if [[ -n "${SPARKLE_PRIVATE_ED_KEY:-}" ]]; then
  printf '%s' "$SPARKLE_PRIVATE_ED_KEY" | "$TOOL" --ed-key-file - "${ARGS[@]}" "$STAGE"
elif [[ -n "${SPARKLE_ED_KEY_FILE:-}" ]]; then
  "$TOOL" --ed-key-file "$SPARKLE_ED_KEY_FILE" "${ARGS[@]}" "$STAGE"
else
  "$TOOL" --account pacerill "${ARGS[@]}" "$STAGE"
fi

mkdir -p "$(dirname "$APPCAST")"
cp "$STAGE/appcast.xml" "$APPCAST"
echo "updated $APPCAST"
