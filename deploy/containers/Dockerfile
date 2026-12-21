# Heptgon OCI image (NFR-06): non-root, works with a read-only root filesystem.
# Build:  docker buildx build -f deploy/containers/Dockerfile -t heptgon:dev --platform linux/amd64,linux/arm64 .
# Run:    docker run --read-only --tmpfs /tmp -v heptgon-state:/var/lib/heptgon \
#           -v $PWD/heptgon.yaml:/etc/heptgon/heptgon.yaml:ro heptgon:dev
ARG RUST_VERSION=1.100.1
FROM rust:${RUST_VERSION}-slim-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p heptgond -p heptgonctl \
    && install -D target/release/heptgond /out/usr/bin/heptgond \
    && install -D target/release/heptgonctl /out/usr/bin/heptgonctl

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 heptgon \
    && useradd --system --uid 10001 --gid 10001 --no-create-home --shell /usr/sbin/nologin heptgon \
    && install -d -o 10001 -g 10001 -m 0700 /var/lib/heptgon \
    && install -d -m 0755 /etc/heptgon
COPY --from=build /out/usr/bin/ /usr/bin/
COPY examples/sim-demo.yaml /etc/heptgon/heptgon.yaml.example
USER 10001:10001
ENV STATE_DIRECTORY=/var/lib/heptgon
VOLUME ["/var/lib/heptgon"]
# The API listens on loopback inside the container; the check runs inside it.
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
    CMD ["heptgonctl", "status", "--config", "/etc/heptgon/heptgon.yaml"]
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/bin/heptgond"]
CMD ["--config", "/etc/heptgon/heptgon.yaml", "--log-format", "json"]
