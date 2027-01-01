# NeoHub

**纯 Rust 编写的高性能开源 AI 模型权重中心与内网分发缓存引擎**  
*Hugging Face Hub 协议私有化兼容平替 —— 专为 `vLLM` / `SGLang` / `NVIDIA Dynamo` 大规模 GPU 推理集群极速冷启动与多机房分发加速而设计*

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Language: Rust](https://img.shields.io/badge/Language-100%25_Rust-dea584.svg)](https://www.rust-lang.org/)
[![UI: Dioxus 0.7](https://img.shields.io/badge/Fullstack_UI-Dioxus_0.7_%2B_Axum_0.8-00add8.svg)](docs/01-research-and-positioning.md)
[![Database: PG & SQLite](https://img.shields.io/badge/Database-PostgreSQL_%2B_SQLite-336791.svg)](docs/03-database-dual-backend.md)

---

## 为什么需要 NeoHub？

在百 GB 级大模型（如 `DeepSeek-V3/R1 671B`、`Qwen3-235B`、`Llama-4`）成为算力集群标配的今天，当 16–64 台 8 卡 GPU 节点因弹性扩容或实例调度**同时并发拉取 200GB–700GB 权重分片**时，传统直连公网或简单 HTTP 反向代理面临严重瓶颈：

- **公网出口瞬间打满与跨境抖动**：数十台机器争抢有限出口带宽，叠加跨境 TLS 断流与上游 HTTP `429` 限流，导致推理容器冷启动耗时从“几十秒”恶化至“数十分钟甚至 `CrashLoopBackOff`”。
- **重复存储与回源浪费**：同一模型的不同 Revision、量化分支或并发节点各自拉取并落盘，造成数倍带宽与 NVMe 空间浪费。
- **上游协议演进兼容断层**：Hugging Face 自 2025–2026 年全面切换至 **Xet / CAS-Bridge** 多跳动态签名重定向架构，大量写死旧版 S3 域名或透传鉴权头的传统代理直接失效。
- **私有化运维栈沉重**：传统模型仓库方案往往需要拼装 Go/Python 后端 + Node.js 前端 + Nginx + Redis + MySQL/PostgreSQL 五六个组件，难以在边缘单机与核心 IDC 之间统一下发。

**NeoHub** 将“企业级私有模型仓库（Harbor for Hugging Face）”与“机房内网线速穿透缓存引擎”收敛进**单一纯 Rust 静态二进制**。推理引擎与客户端无需修改任何一行代码，仅需注入一行环境变量：

```bash
export HF_ENDPOINT=http://neohub.idc.internal:8080
```

即可获得**一次回源全集群共享、Singleflight 边拉边发流式穿透、10G–100G 内网线速分发**与**私有微调模型安全托管**能力。

---

## 核心特性

- **单二进制前后端一体交付（100% Pure Rust）**  
  基于 `Dioxus 0.7 Fullstack` + `Axum 0.8` 构建，SSR/WASM Web 管理控制台与零拷贝 HTTP 数据面编译为单一可执行文件；**零 Python、零 Node.js、零 Redis、零外部消息队列依赖**，无 GC 抖动，常驻内存数十 MB 即可跑满 25GbE/100GbE 机房内网。

- **PostgreSQL + SQLite 双数据库原生支持**  
  通过原生双引擎存储抽象（而非受限的 `sqlx::Any`），单机开发、边缘一体机与离线环境开箱即用 **`SQLite`（WAL 模式 + 读写分离连接池）**；核心 IDC 生产集群无缝切换至 **`PostgreSQL`** 支撑多副本无状态水平扩展与无锁分布式任务队列。

- **CAS 内容寻址去重 + Singleflight 流式穿透缓存**  
  底层按 `SHA-256` 全局内容寻址去重，跨仓库/跨版本共享物理分片；当第 1 台 GPU 节点触发冷缓存回源时，其余 32+ 台并发节点自动合并至同一回源流，基于 **16 MiB 分块位图（Chunk Bitmap）** 实时流式跟读已落盘分块（边拉边发），无需等待几百 GB 整包下载完成。

- **`OpenDAL` 多存储后端统一抽象**  
  基于 Apache `OpenDAL` 原生支持本地 **NVMe RAID 目录**、**NFS 共享存储** 以及 **S3 兼容对象存储（`RustFS`、`MinIO`、Ceph RGW）**，并支持“S3 容量底座 + 节点本地 NVMe 二级读缓存”分层加速与高低水位线 LRU 自动垃圾回收（支持核心模型 Pin 免驱逐）。

- **零 Python 纯 Rust 模型元数据自动解析**  
  内嵌流式 `safetensors` 与 `GGUF` 头部解析器，在数据流经的微秒级时间内（仅读取文件头数 KB JSON/KV 元数据，不加载数 GB 张量进内存）自动提取**参数规模、张量精度分布（`BF16` / `FP8` / `INT4` / `Q4_K_M`）、模型架构与推荐推理显存（VRAM）**。

- **完整 HF 协议兼容、Xet 重定向适配与多站点断点续传**  
  完整实现 Hugging Face Hub 下载（`resolve` + RFC 9110 `Range: bytes=...` `206 Partial Content`）、元数据（`api/models`、`tree`）与私有上传（Git LFS Batch + Commit NDJSON）协议；原生适配 HF **Xet / CAS-Bridge** 跨域签名重定向，支持 **Hugging Face / ModelScope / 上级 NeoHub** 多源自动容灾、跨机房断点续传复制及涉密离线包（Air-Gapped Bundle）导入导出。

---

## 工作流概览

```mermaid
flowchart LR
    subgraph Cluster["GPU 推理集群 (零代码改造)"]
        VLLM["vLLM / SGLang / Dynamo"]
        HFCLI["hf CLI / Python SDK"]
    end

    subgraph NeoHub["NeoHub 单二进制引擎 (Rust)"]
        UI["Dioxus 0.7 Web 控制台 & 管理 API"]
        DP["Axum 零拷贝 HF 数据面 (Singleflight 边拉边发)"]
        META["纯 Rust Safetensors / GGUF 解析器"]
    end

    subgraph Backend["元数据与存储底座"]
        DB["PostgreSQL / SQLite (WAL)"]
        CAS["OpenDAL CAS 存储 (Local NVMe / RustFS / S3)"]
    end

    subgraph Upstream["多上游源与兄弟站点"]
        HF["Hugging Face (含 Xet / CAS-Bridge)"]
        MS["ModelScope 魔搭"]
        PEER["中心仓 / 异地机房 NeoHub"]
    end

    VLLM -->|"HF_ENDPOINT 内网 10G-100G 拉取"| DP
    HFCLI -->|"拉取 / LFS 私有上传"| DP
    DP --> META
    UI --> DB
    DP --> DB
    DP <-->|"SHA-256 寻址 & 16MiB 分块读写"| CAS
    DP -->|"冷缓存单流回源 & 自动容灾"| HF
    DP -->|"国内高速回退"| MS
    DP <-->|"跨站点断点续传同步"| PEER
```

---

## 客户端接入示例（设计预览）

### 1. 服务端单二进制极简启动

```bash
# 模式一：边缘 / 单机极简模式（内置 SQLite WAL + 本地 NVMe 目录，零外部依赖）
neohub-server serve \
  --listen 0.0.0.0:8080 \
  --db-url "sqlite:///var/lib/neohub/meta.db?mode=rwc" \
  --storage-fs-root "/nvme0/neohub-cas"

# 模式二：IDC 生产高可用模式（多副本共享 PostgreSQL + RustFS/S3 + 本地 NVMe 热缓存）
neohub-server serve --config /etc/neohub/production.toml
```

### 2. 推理引擎与开发工具零改造加速

```bash
# 指向机房本地 NeoHub 实例（示例地址）
export HF_ENDPOINT="http://neohub.dc-east.internal:8080"
export HF_TOKEN="nh_prod_xxxxxxxxxxxxxxxxxxxxxxxx"

# vLLM 直接拉取并启动 671B FP8 推理服务
vllm serve deepseek-ai/DeepSeek-R1 --tensor-parallel-size 8

# SGLang 直接拉取并启动推理服务
python3 -m sglang.launch_server --model-path Qwen/Qwen3-235B-A22B-FP8 --tp 8

# 官方 CLI 高并发拉取或上传私有微调权重
hf download Qwen/Qwen2.5-72B-Instruct
hf upload internal-team/qwen2.5-72b-medical-sft ./checkpoints/step-4000
```

---

## 二进制拆分（`neohub-server` vs `neohub`）与 MCP 集成

NeoHub 按职责拆分为两个独立二进制：

- **`neohub-server`（服务端与本机运维）**：`serve`、`init-admin`、`gc`、`bundle export/import`、`token issue`（直接访问服务端 DB 与 CAS 存储卷）。
- **`neohub`（轻量远程客户端与 stdio MCP Server）**：无 Dioxus / Axum / SQLx / OpenDAL 依赖，仅通过 HTTP API 与 NeoHub 交互。

### 1. `neohub` 安装与常用命令

一键安装（Linux x86_64，自动校验 SHA-256，完整说明见 [`docs/08-cli-installation-and-usage.md`](docs/08-cli-installation-and-usage.md)）：

```bash
curl -fsSL https://raw.githubusercontent.com/weironz/neohub/main/scripts/install.sh | sh
```

常用命令：

```bash
export NEOHUB_ENDPOINT="http://127.0.0.1:8080"
export NEOHUB_TOKEN="nh_admin_xxxxxxxxxxxxxxxx"

neohub health
neohub stats
neohub repo list --kind model
neohub repo status Qwen/Qwen3-8B-Demo
neohub repo pin Qwen/Qwen3-8B-Demo
neohub sync prewarm Qwen/Qwen3-8B --pin
neohub upstream list
neohub project list
neohub token list
neohub audit list --action repo.pull --limit 20
neohub update --check        # 检查 CLI 自更新（neohub update 直接升级）
# 任意命令支持 --json 输出原始 JSON 便于脚本/CI 解析
```

### 2. MCP（Model Context Protocol）接入

NeoHub 提供统一协议定义（`2025-03-26`，兼容 `2024-11-05`），暴露 **16 个 Tool**（健康/大盘、仓库查询/状态/Pin、预热/跨站点复制、同步任务、项目、上游探测、Token 元数据、GC、审计）及 **4 个 Resource + 模板**（`neohub://dashboard`、`neohub://repos`、`neohub://upstreams`、`neohub://sync-jobs`、`neohub://repos/{namespace}/{repo}`）：

- **远程 Streamable HTTP MCP**（挂载在管理面端口 `admin_listen` 的 `/mcp`，与数据面物理隔离，Bearer 管理员鉴权）：

```bash
curl -fsS -X POST "http://127.0.0.1:9090/mcp" \
  -H "Authorization: Bearer $NEOHUB_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

- **本地 Coding Agent stdio MCP**（通过 `neohub mcp`）：

```json
{
  "mcpServers": {
    "neohub": {
      "command": "neohub",
      "args": ["mcp"],
      "env": {
        "NEOHUB_ENDPOINT": "http://127.0.0.1:8080",
        "NEOHUB_TOKEN": "nh_admin_xxxxxxxxxxxxxxxx"
      }
    }
  }
}
```

---

## 构建与部署工具（Docker Compose & justfile）

仓库内置 [`justfile`](justfile)、[`Dockerfile`](Dockerfile)、[`docker-compose.yml`](docker-compose.yml)（本地开发与单机栈）与 [`docker-compose.prod.yml`](docker-compose.prod.yml)（PostgreSQL 16 + RustFS 生产高可用栈），配合 [`config/`](config/) 与 [`.env.example`](.env.example) 实现标准化构建与部署：

```bash
# 查看所有可用快捷命令
just

# 1. 初始化本地 .env 与配置模板
just init-env

# 2. 启动本地开发依赖（PostgreSQL + RustFS + 自动建桶）
just dev-deps

# 3. Rust 静态检查与构建
just check
just build-release

# 4. 构建 Docker 镜像 / 启动生产高可用栈
just docker-build
just prod-up

# 5. 远程离线镜像分发与部署（示例）
just deploy-remote user@neohub-node /opt/neohub
```

---

## 架构与调研文档目录

本项目采用**文档驱动设计（Design-First Engineering）**，完整行业调研、架构决策记录（ADR）、数据库 Schema 与协议规范详见 [`docs/`](docs/README.md)：

| 文档编号 | 文档标题 | 核心内容摘要 |
| :--- | :--- | :--- |
| **[docs/README.md](docs/README.md)** | **文档中心总览与设计原则** | 核心架构设计哲学（控制面/数据面解耦、零中间件依赖、单机与云原生兼顾）及角色阅读路径 |
| **[01](docs/01-research-and-positioning.md)** | **Token 工厂生态调研、MatrixHub 拆解与前端框架选型** | 算力平台双模式演进、DaoCloud `d.run` 五层架构拆解、MatrixHub 深度分析、Rust 重构五大优势，以及 `Dioxus 0.7 Fullstack` vs `NSH 0.11` 选型论证 |
| **[02](docs/02-architecture-and-tech-stack.md)** | **系统总体架构、技术栈与单二进制工程结构** | 总体分层架构、Axum 控制面/零拷贝数据面路由隔离、核心 Crate 选型矩阵、Cargo Workspace 目录规划及单机/IDC 高可用双部署拓扑 |
| **[03](docs/03-database-dual-backend.md)** | **PostgreSQL + SQLite 双数据库兼容设计** | `enum DbPool` 原生双擎架构、SQLite WAL + 读写分离池高并发硬化、跨方言统一范式（UUIDv7、JSON、无 Redis 原子任务抢占）及 12 张核心表完整 Schema |
| **[04](docs/04-storage-and-hf-protocol.md)** | **CAS 存储引擎、Singleflight 流式穿透缓存与 HF 协议规范** | 两级扇出 CAS 布局与水位线 LRU GC、16 MiB 分块位图边拉边发引擎、纯 Rust `safetensors`/`GGUF` 解析器、完整 HF 下载/LFS 上传协议与 Xet 重定向适配 |
| **[05](docs/05-neostor-integration-and-roadmap.md)** | **与 NeoStor 算力/Token 工厂集成方案及研发路线图** | `NeoStor` 中心控制面与多站点（模拟示例 `dc-east`/`dc-west`/`dc-global`）`NeoHub` 协同接口契约、`neostor-agent` 运行时注入、Prometheus 指标体系与 M1–M4 研发路线图 |
| **[06](docs/06-development-plan.md)** | **完整工程开发计划与里程碑验收清单（M0–M4）** | 按 Crate、模块文件、双数据库 CI、Mock HF/Xet 测试夹具与并发压测门禁拆解的逐项可执行研发 Checklist |
| **[07](docs/07-quickstart-and-integrations.md)** | **快速入门指南：控制台、`hf` 上传下载与 `NeoStor` 对接** | 控制台初始化与账号密码管理、HF CLI/SDK/vLLM/SGLang 认证上传下载，以及 `NeoStor` 平台集成闭环 |
| **[08](docs/08-cli-installation-and-usage.md)** | **`neohub` CLI 下载安装与基本使用** | `curl \| sh` 一键安装与手动安装、`neohub update` 自更新、认证配置、命令速查、stdio/HTTP MCP 接入与排障 |

---

## 开源许可（License）

本项目基于 **[MIT License](LICENSE)** 开源发布。