# syntax=docker/dockerfile:1
# Build context MUST be the pi-client repository root (see docker-compose.yml).

FROM rust:1-bookworm AS builder
WORKDIR /src
COPY . /src
# Only builds pi-rune-server and its lightweight non-GUI deps (pi-protocol, pi-supervisor).
RUN cargo build --locked --release -p pi-rune-server

FROM node:22-bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl tini \
    && rm -rf /var/lib/apt/lists/*

# Official Pi CLI package (verified from pi docs/quickstart.md):
RUN npm install -g --ignore-scripts @earendil-works/pi-coding-agent \
    && npm cache clean --force

COPY --from=builder /src/target/release/pi-rune-server /usr/local/bin/pi-rune-server

RUN useradd -m -u 10001 -d /data pirune \
    && mkdir -p /workspaces /data \
    && chown -R pirune:pirune /workspaces /data

USER pirune
ENV HOME=/data

VOLUME ["/data", "/workspaces"]
EXPOSE 4179

ENTRYPOINT ["/usr/bin/tini", "--"]
# Inside container bind 0.0.0.0 (publish ONLY to host loopback in docker-compose.yml).
CMD ["pi-rune-server", "--bind", "0.0.0.0", "--port", "4179", "--state-dir", "/data", "--workspace", "/workspaces", "--token-file", "/data/server-token", "--policy", "guarded", "--behind-proxy"]
