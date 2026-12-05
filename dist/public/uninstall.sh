#!/bin/sh
# Removes PaceRill from this Mac / PaceRill をこの Mac から削除する。
#   sudo sh /usr/local/libexec/pacerill/uninstall.sh
# The menu's "Uninstall PaceRill…" runs the copy inside the app with the user's uid and --from-app.
set -u
[ "$(id -u)" -eq 0 ] || { echo "Run with sudo. / sudo をつけて実行してください。" >&2; exit 1; }

uid=${1:-${SUDO_UID:-$(stat -f %u /dev/console)}}
from_app=${2:-}

# Stopping the daemon with SIGTERM removes its pf rules and dummynet pipes. Not being loaded is fine.
launchctl bootout system/com.pacerill.pacerilld 2>/dev/null
rm -f /Library/LaunchDaemons/com.pacerill.pacerilld.plist /var/run/pacerill.sock
rm -rf /usr/local/libexec/pacerill /var/log/pacerill "/Library/Application Support/PaceRill"
rm -f /var/log/pacerill.log

if [ "$uid" -ne 0 ]; then
  user=$(id -un "$uid")
  home=$(dscl . -read "/Users/$user" NFSHomeDirectory | sed 's/^NFSHomeDirectory: //')
  # From the app, the app quits itself afterwards: booting its job out here would kill this script.
  [ "$from_app" = "--from-app" ] || launchctl bootout "gui/$uid/com.pacerill.ui" 2>/dev/null
  rm -f "$home/Library/LaunchAgents/com.pacerill.ui.plist" "$home/Library/Logs/PaceRill-ui.log"
  rm -rf "$home/Library/Caches/com.pacerill.ui" "$home/Library/HTTPStorages/com.pacerill.ui"
  # Through cfprefsd, which would otherwise write its cached copy back. Missing is fine.
  launchctl asuser "$uid" sudo -u "#$uid" defaults delete com.pacerill.ui 2>/dev/null
fi
rm -rf /Applications/PaceRill.app
# Installs from the .pkg leave a receipt; without one this prints an error that does not matter.
pkgutil --forget com.pacerill.pkg > /dev/null 2>&1

echo "PaceRill was removed. / PaceRill を削除しました。"
