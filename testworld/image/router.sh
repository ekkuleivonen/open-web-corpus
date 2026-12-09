#!/bin/sh
set -e
INTERNET_PREFIX=$1
HOME_ADDRESS=$2
CANARY_PORT=$3
MODE=${4:-closed}
UPSTREAM_GATEWAY=${5:-}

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
INSIDE=$(link_holding "$HOME_ADDRESS/")

if [ -n "$UPSTREAM_GATEWAY" ]; then
  ip route replace default via "$UPSTREAM_GATEWAY"
fi

if [ "$MODE" = "upnp" ]; then
  DNAT_ALLOW="iifname \"$OUTSIDE\" ct status dnat accept;"
else
  DNAT_ALLOW=""
fi

if [ "$MODE" = "symmetric" ]; then
  OUTSIDE_IP=$(ip -o -4 addr show dev "$OUTSIDE" | awk '{split($4, a, "/"); print a[1]; exit}')
  LEAVING_RULES="oifname \"$OUTSIDE\" ip protocol udp ip daddr ${INTERNET_PREFIX}11 snat to ${OUTSIDE_IP}:40000-44999; oifname \"$OUTSIDE\" ip protocol udp ip daddr ${INTERNET_PREFIX}12 snat to ${OUTSIDE_IP}:45000-49999; oifname \"$OUTSIDE\" ip protocol udp ip daddr ${INTERNET_PREFIX}13 snat to ${OUTSIDE_IP}:50000-54999; oifname \"$OUTSIDE\" ip protocol udp ip daddr ${INTERNET_PREFIX}14 snat to ${OUTSIDE_IP}:55000-59999; oifname \"$OUTSIDE\" ip protocol udp ip daddr ${INTERNET_PREFIX}20-${INTERNET_PREFIX}29 snat to ${OUTSIDE_IP}:60000-64999; oifname \"$OUTSIDE\" masquerade;"
else
  LEAVING_RULES="oifname \"$OUTSIDE\" masquerade;"
fi

nft -f - <<RULES
table ip router {
  chain leaving { type nat hook postrouting priority 100; $LEAVING_RULES }
  chain arriving { type filter hook input priority 0; iifname "$OUTSIDE" ct state established,related accept; iifname "$OUTSIDE" drop; }
  chain passing { type filter hook forward priority 0; iifname "$OUTSIDE" ct state established,related accept; $DNAT_ALLOW iifname "$OUTSIDE" drop; }
}
RULES

if [ "$MODE" = "upnp" ] || [ "$MODE" = "upnp_blocked" ]; then
  nft -f - <<UPNP_RULES
table inet filter {
  chain miniupnpd {
  }
  chain prerouting {
    type nat hook prerouting priority -100; policy accept;
    jump prerouting_miniupnpd
  }
  chain postrouting {
    type nat hook postrouting priority 100; policy accept;
    jump postrouting_miniupnpd
  }
  chain prerouting_miniupnpd {
  }
  chain postrouting_miniupnpd {
  }
}
UPNP_RULES

  cat > /tmp/miniupnpd.conf <<CONF
ext_ifname=$OUTSIDE
listening_ip=$INSIDE
enable_upnp=yes
enable_natpmp=no
secure_mode=yes
system_uptime=yes
http_port=5000
allow 1024-65535 192.168.0.0/16 1024-65535
deny 0-65535 0.0.0.0/0 0-65535
CONF

  miniupnpd -f /tmp/miniupnpd.conf -P /tmp/miniupnpd.pid -4
  ready_tries=0
  until python3 /opt/fetch.py "http://$HOME_ADDRESS:5000/rootDesc.xml" > /dev/null 2>&1; do
    ready_tries=$((ready_tries + 1))
    if [ "$ready_tries" -gt 100 ]; then
      echo "miniupnpd did not become ready" >&2
      exit 1
    fi
    sleep 0.1
  done
elif [ "$MODE" = "cgnat" ]; then
  OUTSIDE_IP=$(ip -o -4 addr show dev "$OUTSIDE" | awk '{split($4, a, "/"); print a[1]; exit}')
  python3 -u /opt/upnp_cgnat.py "$HOME_ADDRESS" "$OUTSIDE_IP" 5000 &
  ready_tries=0
  until python3 /opt/fetch.py "http://$HOME_ADDRESS:5000/rootDesc.xml" > /dev/null 2>&1; do
    ready_tries=$((ready_tries + 1))
    if [ "$ready_tries" -gt 100 ]; then
      echo "cgnat upnp responder did not become ready" >&2
      exit 1
    fi
    sleep 0.1
  done
fi

exec python3 -u /opt/canary.py "$CANARY_PORT" "$HOME_ADDRESS"
