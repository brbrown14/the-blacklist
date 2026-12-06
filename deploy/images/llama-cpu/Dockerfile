# bb-llama-cpu: llama.cpp `llama-server` for `embed` (bge-m3) and `rerank`
# (bge-reranker-v2-m3). CPU only, AVX2, no AVX-512 (i7-6800K).
# Build context: the repository root (nothing is copied from it).
#   docker build -f deploy/images/llama-cpu/Dockerfile \
#     --build-arg LLAMA_CPP_REF=<release tag> -t bb-llama-cpu:local .

# TODO(owner): pin by digest.
ARG BASE_IMAGE=debian:bookworm-slim

FROM ${BASE_IMAGE} AS build
# TODO(owner): a pinned llama.cpp release tag (for example "b<number>").
# Deliberately no default: tag bumps go through eval Gate B.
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
      -DGGML_NATIVE=OFF \
      -DGGML_AVX=ON -DGGML_AVX2=ON -DGGML_FMA=ON -DGGML_F16C=ON \
      -DGGML_AVX512=OFF \
      -DLLAMA_CURL=OFF \
      -DLLAMA_BUILD_TESTS=OFF \
 && cmake --build build --target llama-server -j "$(nproc)"

FROM ${BASE_IMAGE} AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends libgomp1 libstdc++6 curl \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/llama.cpp/build/bin/llama-server /usr/local/bin/llama-server
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/llama-server"]
CMD ["--help"]
