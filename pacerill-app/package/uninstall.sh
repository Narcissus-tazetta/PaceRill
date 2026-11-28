#!/bin/sh
# Stops PaceRill.app and removes it and its LaunchAgent. Run as the normal user.
set -eu
label=com.pacerill.ui
launchctl bootout "gui/$(id -u)/$label" 2>/dev/null || true
rm -f "$HOME/Library/LaunchAgents/$label.plist"
rm -rf "$HOME/Applications/PaceRill.app"
echo "uninstalled (log left at ~/Library/Logs/PaceRill-ui.log)"
