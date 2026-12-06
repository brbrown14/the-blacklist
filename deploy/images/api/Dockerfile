# bb-api: the public and admin HTTP API.
# Build context: the repository root.
#   docker build -f deploy/images/api/Dockerfile -t bb-api:local .
#
# Runtime: distroless cc (glibc, libgcc, libstdc++; no shell, no package
# manager), non-root, read-only root filesystem (Compose).

# TODO(owner): pin both base images by digest (deploy/release.lock) and set
# the toolchain to the version pinned in Phase 0.
ARG RUST_IMAGE=rust:1.100.1-trixie
ARG RUNTIME_IMAGE=gcr.io/distroless/cc-debian13:nonroot

FROM ${RUST_IMAGE} AS build
# "true" makes a missing Cargo.lock an error (production builds). The lock
# file does not exist in the repository yet: generate it once with
# `cargo generate-lockfile` (or the first `cargo build`) and commit it.
ARG REQUIRE_LOCKFILE=false
ENV CARGO_TERM_COLOR=never \
    SQLX_OFFLINE=true
WORKDIR /src
COPY . .
# rust-toolchain.toml says `stable`, which would make rustup download a
# toolchain during the build; the image's own toolchain is the pin here.
RUN rm -f rust-toolchain.toml
# Static health probe for the shell-less runtime image.
RUN gcc -O2 -static -o /usr/local/bin/bb-healthcheck deploy/images/healthcheck/healthcheck.c
# The cache mounts are shared by the api, cli and worker builds.
# `ort` (a dependency of bb-core) downloads a prebuilt ONNX Runtime during
# this step, so the build needs network access (UNVERIFIED offline).
RUN --mount=type=cache,id=bb-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=bb-cargo-git,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=bb-cargo-target,target=/src/target,sharing=locked \
    set -eu; \
    if [ -f Cargo.lock ]; then \
      locked="--locked"; \
    elif [ "$REQUIRE_LOCKFILE" = "true" ]; then \
      echo "Cargo.lock is missing: generate and commit it before a production build (deploy/README.md)" >&2; \
      exit 1; \
    else \
      locked=""; \
      echo "WARNING: building without Cargo.lock; dependency versions are not reproducible" >&2; \
    fi; \
    cargo build --release $locked -p bb-api; \
    install -D -m 0755 target/release/bb-api /out/bin/bb-api

# Runtime tree: config, optional templates, and the directories the dev
# stack mounts volumes on (so that new volumes inherit the right owner).
RUN set -eu; \
    mkdir -p /out/app/deploy /out/app/crates/bb-api /out/state/objects; \
    cp -r config /out/app/config; \
    rm -f /out/app/config/secrets.enc.yaml /out/app/config/.gitkeep; \
    if [ -f deploy/models.lock ]; then cp deploy/models.lock /out/app/deploy/models.lock; fi; \
    if [ -d crates/bb-api/templates ]; then cp -r crates/bb-api/templates /out/app/crates/bb-api/templates; fi

FROM ${RUNTIME_IMAGE} AS runtime
COPY --from=build /out/bin/bb-api /usr/local/bin/bb-api
COPY --from=build /usr/local/bin/bb-healthcheck /usr/local/bin/bb-healthcheck
COPY --from=build --chown=10001:10001 /out/app/ /app/
COPY --from=build --chown=10001:10001 /out/state/objects/ /var/lib/blacklist/objects/
WORKDIR /app
USER 10001:10001
ENV BB_CONFIG_DIR=/app/config
EXPOSE 8000
ENTRYPOINT ["/usr/local/bin/bb-api"]
