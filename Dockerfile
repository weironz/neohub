# syntax=docker/dockerfile:1.7

# ==============================================================================
# Stage 1: Builder (Rust + WASM + Dioxus 0.7 Fullstack 单二进制 + 静态资产构建)
# ==============================================================================
FROM rust:1-bookworm AS builder

WORKDIR /src

# 安装构建依赖、wasm32 目标、dioxus-cli 与 binaryen wasm-opt
RUN apt-get update && apt-get install -y --no-install-recommends \
        pkg-config \
        libssl-dev \
        ca-certificates \
        curl \
        tar \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add wasm32-unknown-unknown

ARG DX_VERSION=0.7.12
ARG BINARYEN_VERSION=127
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo install --locked dioxus-cli --version "${DX_VERSION}" \
    && ARCH="$(uname -m)" \
    && case "${ARCH}" in \
        x86_64) BIN_ARCH="x86_64-linux" ;; \
        aarch64|arm64) BIN_ARCH="aarch64-linux" ;; \
        *) echo "Unsupported arch: ${ARCH}" && exit 1 ;; \
    esac \
    && mkdir -p /root/.local/share/.dx/tools/binaryen-129/bin \
    && curl -fsSL "https://github.com/WebAssembly/binaryen/releases/download/version_${BINARYEN_VERSION}/binaryen-version_${BINARYEN_VERSION}-${BIN_ARCH}.tar.gz" \
        | tar -xz -C /tmp \
    && cp "/tmp/binaryen-version_${BINARYEN_VERSION}/bin/wasm-opt" /root/.local/share/.dx/tools/binaryen-129/bin/wasm-opt \
    && chmod +x /root/.local/share/.dx/tools/binaryen-129/bin/wasm-opt \
    && rm -rf "/tmp/binaryen-version_${BINARYEN_VERSION}"

COPY . .

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    dx build --release --platform web --package neohub \
    && mkdir -p /out \
    && cp /src/target/dx/neohub/release/web/server /out/neohub \
    && cp -r /src/target/dx/neohub/release/web/public /out/public

# ==============================================================================
# Stage 2: Runtime (最小化生产运行镜像，非 root 用户)
# ==============================================================================
FROM debian:bookworm-slim AS runtime

RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home --uid 10001 --shell /usr/sbin/nologin neohub \
    && mkdir -p /data/neohub/cas /data/neohub/cache /etc/neohub \
    && chown -R neohub:neohub /data/neohub /etc/neohub

COPY --from=builder /out/neohub /usr/local/bin/neohub
COPY --from=builder /out/public /usr/local/bin/public

USER neohub
WORKDIR /data/neohub

# 8080: HF 协议数据面；9090: 管理面 API、Dioxus 0.7 控制台与 Prometheus /metrics
EXPOSE 8080 9090

ENV RUST_LOG=info,neohub=info

HEALTHCHECK --interval=15s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/healthz || exit 1

ENTRYPOINT ["/usr/local/bin/neohub"]
CMD ["serve", "--config", "/etc/neohub/neohub.toml"]
