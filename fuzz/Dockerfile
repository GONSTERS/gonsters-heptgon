# Fuzzing only (ADR-0048): the pinned development image plus one dated nightly and cargo-fuzz.
# The product is always built with the stable toolchain of rust-toolchain.toml.
FROM heptgon-dev:local
ARG NIGHTLY=nightly-2026-12-27
USER root
RUN apt-get update \
    && apt-get install -y --no-install-recommends g++ \
    && rm -rf /var/lib/apt/lists/* \
    && rustup toolchain install ${NIGHTLY} --profile minimal \
    && cargo binstall -y --locked --root /usr/local cargo-fuzz@0.13.2 \
    && mkdir -p /workspace/fuzz/target \
    && chown -R dev /workspace
USER dev
ENV FUZZ_TOOLCHAIN=${NIGHTLY}
