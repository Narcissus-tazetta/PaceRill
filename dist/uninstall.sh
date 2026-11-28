#!/bin/sh
# Removes an observation run without sending anything. Run: sudo sh /usr/local/libexec/pacerill-observe/uninstall.sh
set -u
[ "$(id -u)" -eq 0 ] || { echo "sudo をつけて実行してください" >&2; exit 1; }
launchctl bootout system/com.pacerill.observe 2>/dev/null
rm -f /Library/LaunchDaemons/com.pacerill.observe.plist
rm -f /var/run/pacerill-observe.sock
rm -f /var/log/pacerill-observe.log
rm -rf /var/log/pacerill-observe
rm -rf /usr/local/libexec/pacerill-observe
echo "PaceRill の観測を削除しました。"
