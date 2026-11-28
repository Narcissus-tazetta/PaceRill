#!/bin/sh
# Prints the one command a friend pastes into Terminal.
# Run: dist/make-invite.sh <friend-id>      (needs worker/.master-key and worker/.url)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
id=${1:?usage: make-invite.sh <friend-id>  (letters, digits and - only, up to 32)}
case "$id" in *[!a-z0-9-]*|"") echo "friend-id: a-z 0-9 - only" >&2; exit 1 ;; esac
[ ${#id} -le 32 ] || { echo "friend-id: up to 32 characters" >&2; exit 1; }
key=$(cat "$here/../worker/.master-key")
url=$(cat "$here/../worker/.url")
token=$(printf '%s' "$id" | openssl dgst -sha256 -hmac "$key" -hex | sed 's/^.*= //')
echo "sudo env PACERILL_URL=$url PACERILL_ID=$id PACERILL_TOKEN=$token sh -c \"\$(curl -fsSL $url/dist/install.sh)\""
