FROM python:3.13-slim-trixie AS reader
RUN python -m pip install --no-cache-dir --only-binary=:all: --target=/reader warcio==1.8.2 six==1.17.0

FROM debian:trixie-slim
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends python3 iproute2 nftables conntrack ca-certificates libfaketime miniupnpd-nftables && rm -rf /var/lib/apt/lists/*
COPY --from=reader /reader /usr/lib/python3/dist-packages/
COPY router.sh canary.py fetch.py read_warc.py upnp_cgnat.py lookup.py /opt/
RUN ln -s /usr/lib/*/faketime/libfaketime.so.1 /opt/clock.so && chmod +x /opt/router.sh && ln -s /target/debug/owc /usr/local/bin/owc
