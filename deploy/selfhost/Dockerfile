# syntax=docker/dockerfile:1
# Build context MUST be the pi-client repository root (see docker-compose.yml).

FROM rust:1-bookworm AS builder
# Keep in sync with OPENCODE_REF in .github/workflows/ci.yml and release.yml.
ARG OPENCODE_REF=a8fe768419b218adf18861efc1f11dd5c4de6dad

# Cargo resolves every workspace member manifest even for `-p pi-rune-server`, and apps/desktop
# declares path deps at ../../../opencode/packages/desktop/... — from /src/apps/desktop that
# resolves to /opencode, so a sparse checkout of packages/desktop must exist there.
RUN git init /opencode \
    && git -C /opencode remote add origin https://github.com/anomalyco/opencode.git \
    && git -C /opencode sparse-checkout init --cone \
    && git -C /opencode sparse-checkout set packages/desktop \
    && git -C /opencode fetch --depth 1 origin "$OPENCODE_REF" \
    && git -C /opencode checkout --detach FETCH_HEAD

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
