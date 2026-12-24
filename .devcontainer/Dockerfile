# Heptgon Linux development container (ADR-0001). Linux is the only target OS.
ARG RUST_VERSION=1.100.1
FROM node:26-bookworm-slim AS node
FROM rust:${RUST_VERSION}-slim-bookworm

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates curl git pkg-config libssl-dev \
        mosquitto-clients openssl jq socat \
    && rm -rf /var/lib/apt/lists/*

RUN rustup component add rustfmt clippy llvm-tools-preview \
    && rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu

# Prebuilt cargo tools via cargo-binstall (avoids long source builds).
RUN curl -L --proto '=https' --tlsv1.2 -sSf \
        https://raw.githubusercontent.com/cargo-bins/cargo-binstall/main/install-from-binstall-release.sh | bash \
    && cargo binstall -y --locked cargo-deny cargo-audit cargo-llvm-cov cargo-cyclonedx just \
    && rm -rf /usr/local/cargo/registry

# Node.js for the pages of heptgon-ui only (ADR-0030).
COPY --from=node /usr/local/bin/node /usr/local/bin/
COPY --from=node /usr/local/lib/node_modules/npm /usr/local/lib/node_modules/npm
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && ln -s ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \
    && node --version && npm --version

# Run as an unprivileged user, matching production (non-root).
ARG USERNAME=dev
ARG USER_UID=1000
RUN useradd --uid ${USER_UID} --create-home --shell /bin/bash ${USERNAME} \
    && mkdir -p /usr/local/cargo/registry /workspace/target \
    && chown -R ${USERNAME} /usr/local/cargo /workspace
USER ${USERNAME}
WORKDIR /workspace
