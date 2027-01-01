# NeoHub 构建、开发与部署工具（执行 `just` 查看全部命令）
set shell := ["bash", "-cu"]
set windows-shell := ["C:/Program Files/Git/bin/bash.exe", "-cu"]
set dotenv-load := true

IMAGE_NAME := env_var_or_default("NEOHUB_IMAGE_NAME", "neohub")
PROD_COMPOSE := "-f docker-compose.prod.yml"

default:
    @just --list

# ── 环境初始化 ──

# 从模板初始化 .env 与本地配置文件（已存在则跳过）
init-env:
    @[ -f .env ] || (cp .env.example .env && echo "Created .env from .env.example")
    @[ -f config/standalone.toml ] || (cp config/standalone.toml.example config/standalone.toml && echo "Created config/standalone.toml")
    @[ -f config/production.toml ] || (cp config/production.toml.example config/production.toml && echo "Created config/production.toml")

# ── 本地开发依赖（Docker Compose）──

# 启动本地开发依赖（PostgreSQL + RustFS + 自动建桶）
dev-deps:
    docker compose up -d postgres rustfs rustfs-init

# 停止本地开发依赖（保留数据卷）
dev-deps-down:
    docker compose down

# 重置本地开发依赖并清空数据卷
dev-deps-reset:
    docker compose down -v

# 启动完整本地容器栈（含 NeoHub 应用容器）
dev-up:
    docker compose --profile app up -d --build

# 停止完整本地容器栈
dev-down:
    docker compose --profile app down

# 查看本地容器日志（默认 neohub）
dev-logs service="neohub":
    docker compose --profile app logs -f {{service}}

# ── Rust 构建与质量检查 ──

# 格式化 Rust 代码
fmt:
    cargo fmt --all

# 静态检查（格式 + Clippy + 编译检查）
check:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo check --workspace

# 仅运行 Clippy 严格检查
clippy:
    cargo clippy --workspace --all-targets -- -D warnings

# 运行单元测试与集成测试（SQLite 默认）
test:
    cargo test --workspace

# 运行 SQLite 模式全量测试
test-sqlite:
    cargo test --workspace

# 运行 PostgreSQL 模式双库契约测试（需设置 NEOHUB_TEST_PG_URL）
test-pg url="postgres://neohub:neohub_dev_pass@127.0.0.1:5432/neohub":
    NEOHUB_TEST_PG_URL={{url}} cargo test -p neohub-db --test contract_suite

# 本地 CI 全量门禁检查
ci-local:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace

# 构建 Debug 二进制
build:
    cargo build --workspace

# 构建 Release 服务端二进制
build-release:
    cargo build --release --bin neohub-server

# 构建 Dioxus 0.7 Fullstack 生产包（SSR + WASM）
build-fullstack:
    dx build --release --platform web

# 构建远程管理 CLI 与 stdio MCP 工具（neohub，包名 neohub-cli）
build-cli:
    cargo build --release -p neohub-cli

# 同时构建服务端 Fullstack 包与远程 CLI
build-all: build-fullstack build-cli

# 单机极简模式运行（SQLite WAL + 本地 CAS 目录）
run-standalone config="config/standalone.toml":
    cargo run --bin neohub-server -- serve --config {{config}}

# ── Docker 镜像构建与离线打包 ──

# 构建 NeoHub Docker 镜像
docker-build tag="latest":
    docker build --provenance=false --sbom=false -t {{IMAGE_NAME}}:{{tag}} -f Dockerfile .

# 导出压缩镜像包（适用于内网/离线环境分发）
docker-save tag="latest" out="neohub-image.tar.gz":
    docker save {{IMAGE_NAME}}:{{tag}} | gzip -1 > {{out}}
    @echo "Saved image archive to {{out}}"

# ── 生产部署（Docker Compose）──

# 校验生产 Compose 配置与环境变量渲染
prod-config:
    docker compose {{PROD_COMPOSE}} --env-file .env config --quiet
    @echo "docker-compose.prod.yml config is valid."

# 启动或更新生产栈（需提前准备好 .env 与 config/production.toml）
prod-up:
    docker compose {{PROD_COMPOSE}} --env-file .env up -d

# 本地构建镜像并启动生产栈
prod-up-build:
    docker compose {{PROD_COMPOSE}} --env-file .env up -d --build

# 停止生产栈（保留持久化数据卷）
prod-down:
    docker compose {{PROD_COMPOSE}} --env-file .env down

# 查看生产栈容器状态
prod-ps:
    docker compose {{PROD_COMPOSE}} --env-file .env ps

# 查看生产栈日志（默认 neohub）
prod-logs service="neohub":
    docker compose {{PROD_COMPOSE}} --env-file .env logs -f {{service}}

# 本机构建镜像并推送至远程节点部署（示例：just deploy-remote user@neohub-node /opt/neohub）
deploy-remote host dir="/opt/neohub" tag="latest":
    just docker-build {{tag}}
    docker save {{IMAGE_NAME}}:{{tag}} | gzip -1 | ssh {{host}} "gunzip | docker load"
    git archive --format=tar HEAD | ssh {{host}} "mkdir -p {{dir}} && tar -x -C {{dir}}"
    ssh {{host}} "cd {{dir}} && docker compose {{PROD_COMPOSE}} --env-file .env up -d"
