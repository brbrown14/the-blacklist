# bb-trainer: train/ (and eval/ for the scorer) on CUDA 12.x, Python 3.12, uv.
# A run-to-completion job container (GPU mode `training`); never on the
# run-time path. Build context: the repository root.
#   docker build -f deploy/images/trainer/Dockerfile -t bb-trainer:local .
#
# PyTorch, transformers and optimum come from train/pyproject.toml and
# train/uv.lock; the PyTorch wheel must be a CUDA 12.x build with sm_61
# kernels (UNVERIFIED, Phase 0 task 0.5a). FP32 only: never FP16/autocast.
#
# UNVERIFIED: the entry point. bb-gpu-agent runs
# `docker compose --profile train run --rm trainer <stage>`, so the package
# must accept `python -m blacklist_train <stage>`.

# TODO(owner): pin both by digest. UNVERIFIED tags.
ARG CUDA_RUNTIME_IMAGE=nvidia/cuda:12.6.3-cudnn-runtime-ubuntu24.04
ARG UV_IMAGE=ghcr.io/astral-sh/uv:0.5.11

FROM ${UV_IMAGE} AS uv

FROM ${CUDA_RUNTIME_IMAGE} AS runtime
# "true" makes a missing train/uv.lock an error. It does not exist yet:
# `uv lock` in train/ and eval/, then commit.
ARG REQUIRE_LOCKFILE=false
ENV DEBIAN_FRONTEND=noninteractive \
    UV_LINK_MODE=copy \
    UV_COMPILE_BYTECODE=1 \
    UV_PYTHON_DOWNLOADS=never \
    UV_PYTHON=/usr/bin/python3.12 \
    UV_PROJECT_ENVIRONMENT=/opt/venv \
    PYTHONUNBUFFERED=1
RUN apt-get update \
 && apt-get install -y --no-install-recommends python3.12 python3.12-venv ca-certificates \
 && rm -rf /var/lib/apt/lists/*
COPY --from=uv /uv /usr/local/bin/uv
COPY train/ /app/train/
COPY eval/ /app/eval/
COPY config/ /app/config/
COPY deploy/models.lock /app/deploy/models.lock
WORKDIR /app/train
RUN --mount=type=cache,id=bb-uv-cache,target=/root/.cache/uv \
    set -eu; \
    if [ -f uv.lock ]; then \
      frozen="--frozen"; \
    elif [ "$REQUIRE_LOCKFILE" = "true" ]; then \
      echo "train/uv.lock is missing: run uv lock in train/ and commit it" >&2; exit 1; \
    else \
      frozen=""; echo "WARNING: building without train/uv.lock" >&2; \
    fi; \
    uv sync $frozen --no-dev; \
    # The scorer training lives in eval/ and runs in the same weekly loop.
    uv pip install --python /opt/venv/bin/python /app/eval; \
    rm -f /app/config/secrets.enc.yaml
ENV PATH=/opt/venv/bin:$PATH \
    NVIDIA_VISIBLE_DEVICES=all \
    NVIDIA_DRIVER_CAPABILITIES=compute,utility
USER 10001:10001
ENTRYPOINT ["python", "-m", "blacklist_train"]
CMD ["--help"]
