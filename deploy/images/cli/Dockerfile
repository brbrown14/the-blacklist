# bb-cli: the operator CLI and the one-shot `migrate` container
# (`bb-cli db migrate`; the migrations are embedded in the binary).
# Build context: the repository root.
#   docker build -f deploy/images/cli/Dockerfile -t bb-cli:local .

# TODO(owner): pin both base images by digest (deploy/release.lock).
ARG RUST_IMAGE=rust:1.100.1-trixie
ARG RUNTIME_IMAGE=gcr.io/distroless/cc-debian13:nonroot

FROM ${RUST_IMAGE} AS build
# See deploy/images/api/Dockerfile for REQUIRE_LOCKFILE and the toolchain note.
ARG REQUIRE_LOCKFILE=false
ENV CARGO_TERM_COLOR=never \
    SQLX_OFFLINE=true
WORKDIR /src
COPY . .
RUN rm -f rust-toolchain.toml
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
    cargo build --release $locked -p bb-cli; \
    install -D -m 0755 target/release/bb-cli /out/bin/bb-cli

# Runtime tree, laid out like the repository so that the relative defaults in
# the config resolve from /app: config/, deploy/models.lock, deploy/seed
# (fetch.seed_dir), teacher prompts and schemas, replay fixtures.
RUN set -eu; \
    mkdir -p /out/app/deploy /out/app/crates/bb-analysis /out/app/crates/bb-connectors /out/state/objects; \
    cp -r config /out/app/config; \
    rm -f /out/app/config/secrets.enc.yaml /out/app/config/.gitkeep; \
    if [ -f deploy/models.lock ]; then cp deploy/models.lock /out/app/deploy/models.lock; fi; \
    if [ -d deploy/seed ]; then cp -r deploy/seed /out/app/deploy/seed; fi; \
    if [ -d crates/bb-analysis/prompts ]; then cp -r crates/bb-analysis/prompts /out/app/crates/bb-analysis/prompts; fi; \
    if [ -d crates/bb-analysis/schemas ]; then cp -r crates/bb-analysis/schemas /out/app/crates/bb-analysis/schemas; fi; \
    if [ -d crates/bb-connectors/fixtures ]; then cp -r crates/bb-connectors/fixtures /out/app/crates/bb-connectors/fixtures; fi

FROM ${RUNTIME_IMAGE} AS runtime
COPY --from=build /out/bin/bb-cli /usr/local/bin/bb-cli
COPY --from=build --chown=10001:10001 /out/app/ /app/
COPY --from=build --chown=10001:10001 /out/state/objects/ /var/lib/blacklist/objects/
WORKDIR /app
USER 10001:10001
ENV BB_CONFIG_DIR=/app/config
ENTRYPOINT ["/usr/local/bin/bb-cli"]
