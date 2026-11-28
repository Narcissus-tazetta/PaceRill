#!/bin/sh
# Development install: builds PaceRill.app for this Mac, puts it in ~/Applications and starts it at
# login (user LaunchAgent). The daemon is installed separately (pacerilld/launchd/install.sh).
# Run as the normal user: pacerill-app/package/install.sh
set -eu
[ "$(id -u)" -ne 0 ] || { echo "run as your own user, not root" >&2; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
app="$HOME/Applications/PaceRill.app"
label=com.pacerill.ui
agent="$HOME/Library/LaunchAgents/$label.plist"
log="$HOME/Library/Logs/PaceRill-ui.log"
build="$repo/dist/public/out/dev/PaceRill.app"

ARCH_MODE=native APP_PATH="$build" "$repo/dist/public/build-app.sh"

launchctl bootout "gui/$(id -u)/$label" 2>/dev/null || true
rm -rf "$app"
mkdir -p "$HOME/Applications" "$HOME/Library/LaunchAgents" "$HOME/Library/Logs"
ditto "$build" "$app"

sed -e "s|__APP__|$app|" -e "s|__LOG__|$log|" "$here/$label.plist" > "$agent"
launchctl bootstrap "gui/$(id -u)" "$agent"
echo "installed $app (log: $log)"
