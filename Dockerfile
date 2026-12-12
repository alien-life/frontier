# syntax=docker/dockerfile:1.7

FROM rust:1-bookworm AS builder

WORKDIR /src

# Build the Rust game server (frontier-server)
COPY server-rs/ /src/server-rs/
WORKDIR /src/server-rs
RUN cargo build --release -p frontier-server

# Build the QUIC gateway (frontier-gateway with local ticket signing enabled)
COPY launcher/ /src/launcher/
WORKDIR /src/launcher
RUN cargo build --release -p frontier-gateway --features dev

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates python3 tini \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --home-dir /data --shell /usr/sbin/nologin frontier

COPY --from=builder /src/server-rs/target/release/frontier-server /usr/local/bin/frontier-server
COPY --from=builder /src/launcher/target/release/frontier-gateway /usr/local/bin/frontier-gateway

# Runtime data layout expected by rule layers and local control/dropzone service
RUN mkdir -p /rpcs3/destiny_re/server /rpcs3/destiny_re/play/stable/server /rpcs3/destiny_re/game /rpcs3/XeniaDestiny/server/manifest \
             /opt/frontier/patches/game /opt/frontier/tools /opt/frontier/docker \
             /data/state /data/run /data/composed /data/manifest /data/gw /data/gw-manifest \
             /etc/frontier

COPY server-data/base/server/ /rpcs3/destiny_re/server/
COPY server-data/base/play/ /rpcs3/destiny_re/play/
COPY server-data/base/game/ /rpcs3/destiny_re/game/
# The play settings name the custom items by the stable channel's path
COPY server-data/base/server/custom_items.json /rpcs3/destiny_re/play/stable/server/custom_items.json
COPY server/ /rpcs3/XeniaDestiny/server/
# Data the server opens by path: the economy tables, the bounty grids, the Earth census cells, the Crucible slot files, the item table
COPY design/ /rpcs3/XeniaDestiny/design/
COPY research/ /rpcs3/XeniaDestiny/research/
COPY content/ /rpcs3/XeniaDestiny/content/
COPY patches/game/ /opt/frontier/patches/game/
COPY tools/ /opt/frontier/tools/
COPY docker/default_layers.txt /etc/frontier/default_layers.txt
COPY docker/init.sh /opt/frontier/docker/init.sh
COPY docker/entrypoint.sh /entrypoint.sh
COPY docker/gateway-entrypoint.sh /opt/frontier/docker/gateway-entrypoint.sh
COPY docker/control.py /opt/frontier/docker/control.py

RUN sed -i 's/\r$//' /entrypoint.sh /opt/frontier/docker/init.sh /opt/frontier/docker/gateway-entrypoint.sh /opt/frontier/docker/control.py /etc/frontier/default_layers.txt \
    && chmod 0755 /entrypoint.sh /opt/frontier/docker/init.sh /opt/frontier/docker/gateway-entrypoint.sh /opt/frontier/docker/control.py \
    && ln -sfn /data/state /rpcs3/destiny_re/server/state \
    && ln -sfn /data/manifest/manifest_en_x360.pb /rpcs3/XeniaDestiny/server/manifest/manifest_en_x360.pb \
    && chown -R frontier:frontier /data

USER frontier
WORKDIR /rpcs3/destiny_re/server

ENV FRONTIER_CONTENT_ROOT=/rpcs3/destiny_re \
    FRONTIER_BIND_ADDR=0.0.0.0 \
    FRONTIER_NOTICE_PORT=18090 \
    FRONTIER_LAYERS_FILE=/etc/frontier/default_layers.txt

VOLUME ["/data"]

EXPOSE 8360/tcp 18080/tcp 18080/udp 18090/tcp 18443/udp

HEALTHCHECK --interval=10s --timeout=3s --start-period=15s --retries=3 \
    CMD test -f /data/run/server/ready

ENTRYPOINT ["/usr/bin/tini", "--", "/entrypoint.sh"]
