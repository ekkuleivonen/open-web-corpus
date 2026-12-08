#!/bin/sh
set -e
INTERNET_PREFIX=$1
HOME_ADDRESS=$2
CANARY_PORT=$3

link_holding() {
  ip -o -4 addr | awk -v prefix="$1" 'index($4, prefix) == 1 {print $2}'
}

tries=0
until [ -n "$(link_holding "$INTERNET_PREFIX")" ] && [ -n "$(link_holding "$HOME_ADDRESS/")" ]; do
  tries=$((tries + 1))
  if [ "$tries" -gt 100 ]; then
    echo "this router never got both of its networks" >&2
    exit 1
  fi
  sleep 0.1
done
OUTSIDE=$(link_holding "$INTERNET_PREFIX")

nft -f - <<RULES
table ip router {
  chain leaving { type nat hook postrouting priority 100; oifname "$OUTSIDE" masquerade; }
  chain arriving { type filter hook input priority 0; iifname "$OUTSIDE" ct state established,related accept; iifname "$OUTSIDE" drop; }
  chain passing { type filter hook forward priority 0; iifname "$OUTSIDE" ct state established,related accept; iifname "$OUTSIDE" drop; }
}
RULES

exec python3 -u /opt/canary.py "$CANARY_PORT" "$HOME_ADDRESS"
