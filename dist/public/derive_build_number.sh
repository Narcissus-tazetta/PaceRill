#!/usr/bin/env bash
# Derives CFBundleVersion / sparkle:version from X.Y.Z.
#
# Sparkle decides whether an update exists from this number alone, not from the version string, so
# it is always derived instead of typed: major*10000 + minor*100 + patch (0.2.1 -> 201). Dropping
# the dots instead would order 1.2.10 (1210) after 1.3.0 (130).
set -euo pipefail

VERSION="${1:?version required (X.Y.Z)}"

if [[ ! "$VERSION" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]]; then
  echo "version must be X.Y.Z with numeric components: $VERSION" >&2
  exit 1
fi

MAJOR=$((10#${BASH_REMATCH[1]}))
MINOR=$((10#${BASH_REMATCH[2]}))
PATCH=$((10#${BASH_REMATCH[3]}))

if ((MINOR > 99 || PATCH > 99)); then
  echo "minor/patch must be <= 99 to keep build numbers ordered: $VERSION" >&2
  exit 1
fi

echo $((MAJOR * 10000 + MINOR * 100 + PATCH))
