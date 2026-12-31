# Heptgon OCI image (NFR-06): non-root, works with a read-only root filesystem.
# Build:  docker buildx build -f deploy/containers/Dockerfile -t heptgon:dev --platform linux/amd64,linux/arm64 .
# Run:    docker run --read-only --tmpfs /tmp -v heptgon-state:/var/lib/heptgon \
#           -v $PWD/heptgon.yaml:/etc/heptgon/heptgon.yaml:ro heptgon:dev
# The web UI is an image of its own: --target ui (docs/ui.md). Without --target this file builds the daemon.
# Every base image is pinned by digest (the index, for both architectures). A new toolchain or
# image needs a new digest: docker buildx imagetools inspect <image>
ARG RUST_VERSION=1.100.1

# Node.js is only here: the pages of heptgon-ui are the same for every architecture.
FROM --platform=$BUILDPLATFORM node:26-bookworm-slim@sha256:91800df00693b328158b9ed5ed77eb28d63afdba500fed37789eed57dc17e214 AS web
# The pages take the version from the workspace and the manual from the documentation.
WORKDIR /src/crates/heptgon-ui/web
COPY Cargo.toml /src/
COPY docs/user-manual.md docs/user-manual.id.md /src/docs/
COPY crates/heptgon-ui/web/package.json crates/heptgon-ui/web/package-lock.json ./
RUN npm ci --ignore-scripts
COPY crates/heptgon-ui/web/ ./
RUN npm run build

# deploy/packaging/build.sh takes the pages from here.
FROM scratch AS web-files
COPY --from=web /src/crates/heptgon-ui/web/dist /

FROM rust:${RUST_VERSION}-slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a AS build-ui
WORKDIR /src
COPY . .
COPY --from=web /src/crates/heptgon-ui/web/dist crates/heptgon-ui/web/dist
RUN HEPTGON_UI_REQUIRE_WEB=1 cargo build --release --locked -p heptgon-ui \
    && install -D target/release/heptgon-ui /out/usr/bin/heptgon-ui

# It connects to nothing but heptgond on loopback, so it needs no CA bundle.
FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS ui
# Group 10001 is the group of heptgond in its image: it may read the token copy.
RUN groupadd --system --gid 10001 heptgon \
    && groupadd --system --gid 10002 heptgon-ui \
    && useradd --system --uid 10002 --gid 10002 --groups 10001 --no-create-home --shell /usr/sbin/nologin heptgon-ui \
    && install -d -o 10002 -g 10002 -m 0700 /var/lib/heptgon-ui \
    && install -d -m 0755 /etc/heptgon-ui
COPY --from=build-ui /out/usr/bin/ /usr/bin/
COPY examples/heptgon-ui.yaml /etc/heptgon-ui/heptgon-ui.yaml.example
COPY LICENSE NOTICE THIRD-PARTY-LICENSES /usr/share/doc/heptgon-ui/
# Without a group here, the container gets both groups.
USER 10002
ENV STATE_DIRECTORY=/var/lib/heptgon-ui NO_COLOR=1
VOLUME ["/var/lib/heptgon-ui"]
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 CMD ["heptgon-ui", "health"]
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/bin/heptgon-ui"]
CMD ["serve"]

FROM rust:${RUST_VERSION}-slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p heptgond -p heptgonctl \
    && install -D target/release/heptgond /out/usr/bin/heptgond \
    && install -D target/release/heptgonctl /out/usr/bin/heptgonctl

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 heptgon \
    && useradd --system --uid 10001 --gid 10001 --no-create-home --shell /usr/sbin/nologin heptgon \
    && install -d -o 10001 -g 10001 -m 0700 /var/lib/heptgon \
    && install -d -m 0755 /etc/heptgon
COPY --from=build /out/usr/bin/ /usr/bin/
COPY examples/sim-demo.yaml /etc/heptgon/heptgon.yaml.example
COPY LICENSE NOTICE THIRD-PARTY-LICENSES /usr/share/doc/heptgon/
USER 10001:10001
ENV STATE_DIRECTORY=/var/lib/heptgon
VOLUME ["/var/lib/heptgon"]
# The API listens on loopback inside the container; the check runs inside it.
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
    CMD ["heptgonctl", "status", "--config", "/etc/heptgon/heptgon.yaml"]
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/bin/heptgond"]
CMD ["--config", "/etc/heptgon/heptgon.yaml", "--log-format", "json"]
