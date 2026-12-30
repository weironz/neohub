# syntax=docker/dockerfile:1.7

# ==============================================================================
# Stage 1: Builder (Rust + WASM + Dioxus 0.7 Fullstack 单二进制构建)
# ==============================================================================
FROM rust:1-bookworm AS builder

WORKDIR /src

# 安装构建依赖与 wasm32 编译目标
RUN apt-get update && apt-get install -y --no-install-recommends \
        pkg-config \
        libssl-dev \
        ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add wasm32-unknown-unknown

# 可选：如使用 Dioxus CLI 打包前端 WASM 资产，可取消注释以下安装步骤
# RUN cargo install --locked dioxus-cli

COPY . .

# 编译服务端 Release 二进制（后续源码落地后可按需切换为 dx bundle --release）
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --bin neohub \
    && cp /src/target/release/neohub /usr/local/bin/neohub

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

COPY --from=builder /usr/local/bin/neohub /usr/local/bin/neohub

USER neohub
WORKDIR /data/neohub

# 8080: HF 协议数据面 / Web 控制台；9090: 管理面 API 与 Prometheus /metrics
EXPOSE 8080 9090

ENV RUST_LOG=info,neohub=info

HEALTHCHECK --interval=15s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/healthz || exit 1

ENTRYPOINT ["/usr/local/bin/neohub"]
CMD ["serve", "--config", "/etc/neohub/neohub.toml"]
