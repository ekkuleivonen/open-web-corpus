FROM debian:trixie-slim
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends python3 procps iproute2 nftables conntrack ca-certificates miniupnpd-nftables && rm -rf /var/lib/apt/lists/*
COPY router.sh canary.py fetch.py upnp_cgnat.py control_client.py /opt/
RUN chmod +x /opt/router.sh && ln -s /target/debug/owc /usr/local/bin/owc
