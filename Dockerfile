# syntax=docker/dockerfile:1.7

# ==============================================================================
# Stage 1: Builder (Rust + WASM + Dioxus 0.7 Fullstack + neohub CLI)
# ==============================================================================
FROM rust:1-bookworm AS builder

WORKDIR /src

# 安装构建依赖、wasm32 目标、预编译 dioxus-cli 与 binaryen wasm-opt
RUN apt-get update && apt-get install -y --no-install-recommends \
        pkg-config \
        libssl-dev \
        ca-certificates \
        curl \
        tar \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add wasm32-unknown-unknown

ARG DX_VERSION=0.7.12
ARG BINARYEN_VERSION=129
RUN ARCH="$(uname -m)" \
    && case "${ARCH}" in \
        x86_64) DX_TRIPLE="x86_64-unknown-linux-gnu"; BIN_ARCH="x86_64-linux" ;; \
        aarch64|arm64) DX_TRIPLE="aarch64-unknown-linux-gnu"; BIN_ARCH="aarch64-linux" ;; \
        *) echo "Unsupported arch: ${ARCH}" && exit 1 ;; \
    esac \
    && mkdir -p /tmp/dx-dist "/root/.local/share/.dx/tools/binaryen-${BINARYEN_VERSION}/bin" \
    && curl -fsSL "https://github.com/DioxusLabs/dioxus/releases/download/v${DX_VERSION}/dx-${DX_TRIPLE}.tar.gz" \
        | tar -xz -C /tmp/dx-dist \
    && DX_BIN="$(find /tmp/dx-dist -type f -name dx | head -n 1)" \
    && test -n "${DX_BIN}" \
    && install -m 0755 "${DX_BIN}" /usr/local/bin/dx \
    && rm -rf /tmp/dx-dist \
    && curl -fsSL "https://github.com/WebAssembly/binaryen/releases/download/version_${BINARYEN_VERSION}/binaryen-version_${BINARYEN_VERSION}-${BIN_ARCH}.tar.gz" \
        | tar -xz -C /tmp \
    && install -m 0755 "/tmp/binaryen-version_${BINARYEN_VERSION}/bin/wasm-opt" /usr/local/bin/wasm-opt \
    && install -m 0755 "/tmp/binaryen-version_${BINARYEN_VERSION}/bin/wasm-opt" "/root/.local/share/.dx/tools/binaryen-${BINARYEN_VERSION}/bin/wasm-opt" \
    && rm -rf "/tmp/binaryen-version_${BINARYEN_VERSION}" \
    && dx --version

COPY . .

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    dx build --release --platform web --package neohub \
    && cargo build --locked --release -p neohub-cli \
    && mkdir -p /out \
    && DX_WEB="$(find /src/target/dx -type d -path '*/release/web' | head -n 1)" \
    && test -n "${DX_WEB}" && test -x "${DX_WEB}/server" \
    && cp "${DX_WEB}/server" /out/neohub-server \
    && cp -r "${DX_WEB}/public" /out/public \
    && cp /src/target/release/neohub /out/neohub

# ==============================================================================
# Stage 2: Runtime (最小化生产运行镜像，非 root 用户)
# ==============================================================================
FROM debian:bookworm-slim AS runtime

RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        git \
        tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home --uid 10001 --shell /usr/sbin/nologin neohub \
    && mkdir -p /data/neohub/cas /data/neohub/cache /etc/neohub \
    && chown -R neohub:neohub /data/neohub /etc/neohub

COPY --from=builder /out/neohub-server /usr/local/bin/neohub-server
COPY --from=builder /out/public /usr/local/bin/public
COPY --from=builder /out/neohub /usr/local/bin/neohub

USER neohub
WORKDIR /data/neohub

# 8080: HF 协议数据面；9090: 管理面 API、MCP /mcp、Dioxus 0.7 控制台与 Prometheus /metrics
EXPOSE 8080 9090

ENV RUST_LOG=info,neohub=info

HEALTHCHECK --interval=15s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/healthz || exit 1

ENTRYPOINT ["/usr/local/bin/neohub-server"]
CMD ["serve", "--config", "/etc/neohub/neohub.toml"]
