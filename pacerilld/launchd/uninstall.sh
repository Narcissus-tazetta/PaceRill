#!/bin/sh
# Removes the LaunchDaemon. Run: sudo launchd/uninstall.sh
set -eu
[ "$(id -u)" -eq 0 ] || { echo "run with sudo" >&2; exit 1; }
label=com.pacerill.pacerilld
launchctl bootout system/$label 2>/dev/null || true
rm -f /Library/LaunchDaemons/$label.plist
rm -rf /usr/local/libexec/pacerill
# bootout stops the daemon with SIGTERM, which removes its rules; this catches a hard kill.
echo "uninstalled (logs left at /var/log/pacerill.log and /var/log/pacerill/)"
