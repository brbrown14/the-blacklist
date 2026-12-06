# bb-llama-cuda: llama.cpp `llama-server` with CUDA 12 for the overnight
# teacher (Qwen3-8B Q5_K_M) on the GTX 1080 Ti (Pascal, sm_61).
# Build context: the repository root (nothing is copied from it).
#   docker build -f deploy/images/llama-cuda/Dockerfile \
#     --build-arg LLAMA_CPP_REF=<release tag> -t bb-llama-cuda:local .
#
# CUDA 12.x only: CUDA 13 dropped pre-Turing cards (G-05).

# TODO(owner): pin both by digest. UNVERIFIED tags (any CUDA 12.4–12.9
# devel/runtime pair works).
ARG CUDA_DEVEL_IMAGE=nvidia/cuda:12.6.3-devel-ubuntu24.04
ARG CUDA_RUNTIME_IMAGE=nvidia/cuda:12.6.3-runtime-ubuntu24.04

FROM ${CUDA_DEVEL_IMAGE} AS build
# TODO(owner): the same pinned llama.cpp release tag as bb-llama-cpu.
ARG LLAMA_CPP_REF=""
RUN apt-get update \
 && apt-get install -y --no-install-recommends build-essential cmake git ca-certificates \
 && rm -rf /var/lib/apt/lists/*
RUN test -n "$LLAMA_CPP_REF" || { echo "LLAMA_CPP_REF is not set: pin a llama.cpp release tag in .env (deploy/README.md)" >&2; exit 1; }
RUN git clone --depth 1 --branch "$LLAMA_CPP_REF" https://github.com/ggml-org/llama.cpp.git /src/llama.cpp
WORKDIR /src/llama.cpp
RUN cmake -B build \
      -DCMAKE_BUILD_TYPE=Release \
      -DBUILD_SHARED_LIBS=OFF \
      -DGGML_CUDA=ON \
      -DCMAKE_CUDA_ARCHITECTURES=61 \
      -DGGML_NATIVE=OFF \
      -DGGML_AVX=ON -DGGML_AVX2=ON -DGGML_FMA=ON -DGGML_F16C=ON \
      -DGGML_AVX512=OFF \
      -DLLAMA_CURL=OFF \
      -DLLAMA_BUILD_TESTS=OFF \
 && cmake --build build --target llama-server -j "$(nproc)"

FROM ${CUDA_RUNTIME_IMAGE} AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends libgomp1 curl \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/llama.cpp/build/bin/llama-server /usr/local/bin/llama-server
ENV NVIDIA_VISIBLE_DEVICES=all \
    NVIDIA_DRIVER_CAPABILITIES=compute,utility
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/llama-server"]
CMD ["--help"]
