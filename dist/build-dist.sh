#!/bin/sh
# Builds the observation package (universal binary, ad-hoc signed) and the installer.
# Output: dist/out/{pacerill-observe-<version>.tar.gz, install.sh}
# Run: dist/build-dist.sh   then upload both with the commands it prints.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/.." && pwd)
out="$here/out"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo/pacerilld/Cargo.toml" | head -1)

# Lowest macOS the package must run on (the friends all have 26 or newer).
export MACOSX_DEPLOYMENT_TARGET=26.0
for t in aarch64-apple-darwin x86_64-apple-darwin; do
  (cd "$repo" && cargo build --release --locked -p pacerilld --target "$t")
done

rm -rf "$out"; mkdir -p "$out/pkg"
lipo -create \
  "$repo/target/aarch64-apple-darwin/release/pacerilld" \
  "$repo/target/x86_64-apple-darwin/release/pacerilld" \
  -output "$out/pkg/pacerilld"
# An unsigned arm64 binary does not run; ad-hoc is enough because curl downloads carry no quarantine.
codesign --force --sign - "$out/pkg/pacerilld"
cp "$here/com.pacerill.observe.plist" "$here/uninstall.sh" "$out/pkg/"
tar -czf "$out/pacerill-observe-$version.tar.gz" -C "$out/pkg" .
sha=$(shasum -a 256 "$out/pacerill-observe-$version.tar.gz" | cut -d' ' -f1)
sed -e "s|__SHA256__|$sha|" -e "s|__VERSION__|$version|" "$here/install.sh.in" > "$out/install.sh"
rm -rf "$out/pkg"

lipo -archs "$repo/target/aarch64-apple-darwin/release/pacerilld" >/dev/null
echo "built $out/pacerill-observe-$version.tar.gz ($(du -h "$out/pacerill-observe-$version.tar.gz" | cut -f1))"
echo "upload:"
echo "  cd worker && npx wrangler r2 object put pacerill-data/dist/pacerill-observe-$version.tar.gz --file ../dist/out/pacerill-observe-$version.tar.gz --remote"
echo "  cd worker && npx wrangler r2 object put pacerill-data/dist/install.sh --file ../dist/out/install.sh --content-type text/plain --remote"
