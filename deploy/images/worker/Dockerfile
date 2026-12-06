# bb-worker: queue consumers and the run-time chain (ONNX Runtime through `ort`).
# Build context: the repository root. Two runtime targets:
#
#   cuda  nvidia/cuda 12.x cuDNN runtime; chain FP32 on the GPU in `inference`
#         mode, INT8 on the CPU otherwise:
#           docker build -f deploy/images/worker/Dockerfile --target cuda \
#             --build-arg WORKER_FEATURES=cuda -t bb-worker:local .
#   cpu   Debian slim; chain always on the CPU provider (dev, CI, DR stage 2):
#           docker build -f deploy/images/worker/Dockerfile --target cpu \
#             --build-arg WORKER_FEATURES= -t bb-worker:cpu .
#
# Both are Debian/Ubuntu bases, not distroless: maint.disk_guard shells out
# to `df -P` (coreutils).
#
# ONNX Runtime libraries — strategy and what is UNVERIFIED:
#   * `ort` 2.0-rc with its default `download-binaries` feature fetches a
#     prebuilt ONNX Runtime at build time (network needed). Without the
#     `cuda` feature it is linked statically: nothing to ship.
#   * With `--features cuda` (bb-worker -> bb-core/cuda -> ort/cuda) the
#     download is the CUDA 12 build, and the execution-provider libraries
#     (libonnxruntime_providers_shared.so, libonnxruntime_providers_cuda.so,
#     and libonnxruntime.so* if the build links dynamically) are placed in
#     target/release by ort's `copy-dylibs` feature. They are copied next to
#     the binary below and that directory is on LD_LIBRARY_PATH, which is
#     where ONNX Runtime looks for its providers. UNVERIFIED: the exact file
#     set for the pinned ort version.
#   * The CUDA provider needs CUDA 12.x and cuDNN 9 at run time: the `cuda`
#     target's base image provides them. UNVERIFIED: that the prebuilt
#     provider still ships sm_61 (Pascal) kernels — Phase 0 task 0.5a. If it
#     does not, the worker falls back to the CPU provider and raises
#     ChainOnCpu; pin an older ONNX Runtime or build one from source.
#   * Alternative, if a self-built ONNX Runtime is ever needed: build ort
#     with `load-dynamic` instead of `download-binaries` (a Cargo feature
#     change in the workspace manifest, not in this file), copy the library
#     into the image and point ORT_DYLIB_PATH at libonnxruntime.so.
#   * Never FP16 on this card: nothing here enables it.

# TODO(owner): pin every base image by digest (deploy/release.lock).
ARG RUST_IMAGE=rust:1.100.1-trixie
ARG CPU_RUNTIME_IMAGE=debian:trixie-slim
# The build image is trixie because the prebuilt ONNX Runtime that `ort`
# downloads needs glibc >= 2.38 (bookworm has 2.36 and fails at link time).
# UNVERIFIED: the cuda runtime below (Ubuntu 24.04, glibc 2.39) is older than
# the build image's glibc (trixie: 2.41); if the cuda worker fails to start
# with a GLIBC_2.4x symbol error, build that target on an Ubuntu 24.04 base.
ARG CUDA_RUNTIME_IMAGE=nvidia/cuda:12.6.3-cudnn-runtime-ubuntu24.04

FROM ${RUST_IMAGE} AS build
# See deploy/images/api/Dockerfile for REQUIRE_LOCKFILE and the toolchain note.
ARG REQUIRE_LOCKFILE=false
# "cuda" for the GPU image, empty for the CPU image.
ARG WORKER_FEATURES=""
ENV CARGO_TERM_COLOR=never \
    SQLX_OFFLINE=true
WORKDIR /src
COPY . .
RUN rm -f rust-toolchain.toml
RUN gcc -O2 -static -o /usr/local/bin/bb-healthcheck deploy/images/healthcheck/healthcheck.c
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
    if [ -n "$WORKER_FEATURES" ]; then features="--features $WORKER_FEATURES"; else features=""; fi; \
    cargo build --release $locked -p bb-worker $features; \
    mkdir -p /out/bin; \
    install -m 0755 target/release/bb-worker /out/bin/bb-worker; \
    # Execution-provider libraries, when this build produced any (cuda only).
    find target/release -maxdepth 1 -name 'libonnxruntime*.so*' -exec cp -P {} /out/bin/ \; ; \
    ls -l /out/bin

# Runtime tree, laid out like the repository (see deploy/images/cli/Dockerfile).
RUN set -eu; \
    mkdir -p /out/app/deploy /out/app/crates/bb-analysis /out/app/crates/bb-connectors \
             /out/state/objects /out/state/tmp /out/state/cache; \
    cp -r config /out/app/config; \
    rm -f /out/app/config/secrets.enc.yaml /out/app/config/.gitkeep; \
    if [ -f deploy/models.lock ]; then cp deploy/models.lock /out/app/deploy/models.lock; fi; \
    if [ -d deploy/seed ]; then cp -r deploy/seed /out/app/deploy/seed; fi; \
    if [ -d crates/bb-analysis/prompts ]; then cp -r crates/bb-analysis/prompts /out/app/crates/bb-analysis/prompts; fi; \
    if [ -d crates/bb-analysis/schemas ]; then cp -r crates/bb-analysis/schemas /out/app/crates/bb-analysis/schemas; fi; \
    if [ -d crates/bb-connectors/fixtures ]; then cp -r crates/bb-connectors/fixtures /out/app/crates/bb-connectors/fixtures; fi

# ---------------------------------------------------------------- cpu target
FROM ${CPU_RUNTIME_IMAGE} AS cpu
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates libstdc++6 \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/bin/ /usr/local/bin/
COPY --from=build /usr/local/bin/bb-healthcheck /usr/local/bin/bb-healthcheck
COPY --from=build --chown=10001:10001 /out/app/ /app/
COPY --from=build --chown=10001:10001 /out/state/objects/ /var/lib/blacklist/objects/
COPY --from=build --chown=10001:10001 /out/state/tmp/ /var/tmp/blacklist/
COPY --from=build --chown=10001:10001 /out/state/cache/ /var/cache/blacklist/models/
WORKDIR /app
USER 10001:10001
ENV BB_CONFIG_DIR=/app/config \
    LD_LIBRARY_PATH=/usr/local/bin
EXPOSE 9100
ENTRYPOINT ["/usr/local/bin/bb-worker"]

# --------------------------------------------------------------- cuda target
FROM ${CUDA_RUNTIME_IMAGE} AS cuda
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates libstdc++6 \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/bin/ /usr/local/bin/
COPY --from=build /usr/local/bin/bb-healthcheck /usr/local/bin/bb-healthcheck
COPY --from=build --chown=10001:10001 /out/app/ /app/
COPY --from=build --chown=10001:10001 /out/state/objects/ /var/lib/blacklist/objects/
COPY --from=build --chown=10001:10001 /out/state/tmp/ /var/tmp/blacklist/
COPY --from=build --chown=10001:10001 /out/state/cache/ /var/cache/blacklist/models/
WORKDIR /app
USER 10001:10001
# The base image's CUDA and cuDNN directories stay on the path.
ENV BB_CONFIG_DIR=/app/config \
    LD_LIBRARY_PATH=/usr/local/bin:/usr/local/cuda/lib64:/usr/local/nvidia/lib:/usr/local/nvidia/lib64 \
    NVIDIA_VISIBLE_DEVICES=all \
    NVIDIA_DRIVER_CAPABILITIES=compute,utility
EXPOSE 9100
ENTRYPOINT ["/usr/local/bin/bb-worker"]
