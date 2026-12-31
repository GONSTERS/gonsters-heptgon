# Demo only: heptgond from the released .deb, so that nothing has to be compiled.
FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS fetch
ARG VERSION=1.4.1
ARG TARGETARCH
ADD https://github.com/GONSTERS/gonsters-heptgon/releases/download/v${VERSION}/heptgon_${VERSION}-1_${TARGETARCH}.deb /tmp/heptgon.deb
# Checksums of SHA256SUMS of that release. A new version needs new ones.
RUN case "${TARGETARCH}" in \
      amd64) sum=cb091d32e4387e46b3068927ee70a3abb848758f4b3329ba231ea0618657d95c ;; \
      arm64) sum=a3fcec68148e4bcae5d21c68d7e5de78401c7745e6dd2f89b6778fbb77d69578 ;; \
      *) echo "no package for ${TARGETARCH}" >&2; exit 1 ;; \
    esac \
    && echo "$sum  /tmp/heptgon.deb" | sha256sum -c - \
    && dpkg-deb -x /tmp/heptgon.deb /out

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
COPY --from=fetch /out/usr/bin/ /usr/bin/
COPY --from=fetch /out/usr/share/doc/ /usr/share/doc/
RUN useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin heptgon \
    && install -d -o 10001 -g 10001 -m 0700 /var/lib/heptgon \
    && install -d -o 10001 -g 10001 -m 0755 /run/heptgon-demo
USER 10001
ENV NO_COLOR=1 STATE_DIRECTORY=/var/lib/heptgon
ENTRYPOINT ["/bin/sh", "-c", "umask 027; head -c 32 /dev/urandom | sha256sum | cut -d' ' -f1 >/run/heptgon-demo/metrics-token; chmod 0644 /run/heptgon-demo/metrics-token; exec /usr/bin/heptgond --config /etc/heptgon/heptgon.yaml"]
