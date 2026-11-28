#!/bin/sh
# Installs pacerilld as a LaunchDaemon. Run: sudo launchd/install.sh [path/to/pacerilld]
set -eu
[ "$(id -u)" -eq 0 ] || { echo "run with sudo" >&2; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
bin=${1:-$here/../../target/release/pacerilld}
[ -x "$bin" ] || { echo "$bin: not built (cargo build --release)" >&2; exit 1; }
if pgrep -x pacerilld >/dev/null; then
  echo "another pacerilld is running (dev run?); stop it first" >&2
  exit 1
fi

label=com.pacerill.pacerilld
dst=/Library/LaunchDaemons/$label.plist
# Root-owned copy: launchd runs this as root, so it must not live in a user-writable tree.
install -d -o root -g wheel -m 755 /usr/local/libexec/pacerill
install -o root -g wheel -m 755 "$bin" /usr/local/libexec/pacerill/pacerilld
# Group admin may read the observation log (it names the programs that upload).
install -d -o root -g admin -m 750 /var/log/pacerill
install -o root -g wheel -m 644 "$here/$label.plist" "$dst"
launchctl bootout system/$label 2>/dev/null || true
# bootout returns while the daemon is still removing its pf rules; bootstrapping before it is gone fails with EIO.
i=0
while launchctl print system/$label >/dev/null 2>&1 && [ $i -lt 30 ]; do
  sleep 1
  i=$((i + 1))
done
launchctl bootstrap system "$dst"
echo "installed; status: /usr/local/libexec/pacerill/pacerilld ctl status"
