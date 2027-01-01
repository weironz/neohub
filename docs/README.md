# NeoHub 技术调研与系统架构设计文档中心

欢迎查阅 **NeoHub** 技术文档套件。本目录完整收录了 NeoHub 从**行业生态调研、架构边界划定、双数据库兼容设计、CAS 流式穿透存储引擎、Hugging Face 协议规范**到**多机房算力平台集成路线图**的全套工程设计规范。

---

## 一、核心架构设计原则

NeoHub 的每一项模块划分与技术选型均严格遵循以下四条工程原则：

### 1. 控制面与重 I/O 数据面严格路由解耦
- **平台级解耦**：算力与 MaaS 平台（如 `NeoStor`）负责“模型广场商品目录、GPU 容器编排、Token 计费路由”等强业务状态控制面；`NeoHub` 专职承担“百 GB 级模型权重存储、穿透缓存与机房内网线速分发”重 I/O 数据面。中心控制面永不经手模型权重字节流。
- **进程内解耦**：虽然 NeoHub 采用单二进制前后端一体架构，但在 `Axum 0.8` 顶层路由器中，`Dioxus 0.7` SSR/WASM 管理控制台（及 `#[server]` RPC）与 Hugging Face 权重分发数据面（`/{ns}/{repo}/resolve/{rev}/{path}`）挂载在完全隔离的 `Tower` 中间件栈上。数据面禁用请求体全量缓冲（Body Buffering）、跳过 UI 会话渲染开销，直通底层异步文件/对象流。

### 2. 零外部中间件依赖（Zero External Middleware）
- 拒绝在基础设施软件中引入 Redis、RabbitMQ、Kafka、Nginx 或 Python/Node.js Sidecar。
- **并发协调**通过进程内无锁 `DashMap` + `tokio::sync::watch` Singleflight 状态机实现；**持久化异步任务队列**直接基于数据库原语（PostgreSQL `FOR UPDATE SKIP LOCKED` / SQLite `BEGIN IMMEDIATE` 原子抢占）构建；**模型元数据提取**通过内嵌纯 Rust `safetensors` / `GGUF` 解析器在流式传输中微秒级完成。

### 3. 开箱即用单机模式与云原生多副本高可用兼顾
- **向下极致收敛（Scale-Down）**：在开发笔记本、单台 8 卡推理一体机或涉密离线环境，一条命令即可依托内置 `SQLite (WAL 读写分离池)` + 本地目录零配置启动。
- **向上水平扩展（Scale-Out）**：在拥有数百台 GPU 节点的核心 IDC，同一套二进制可直接切换至 `PostgreSQL` 集群 + `RustFS / MinIO` S3 兼容对象存储（配合本地 NVMe 二级读缓存），以无状态多副本形态横向扩展吞吐与高可用能力。

### 4. 协议原生保真与上游演进韧性
- 对下游客户端严格遵循 `huggingface_hub`、`hf_transfer`、`vLLM`、`SGLang` 所依赖的每一个 HTTP 细节契约（包括 `X-Repo-Commit`、`X-Linked-Etag`、`X-Linked-Size`、RFC 9110 `Range: bytes=...` `206 Partial Content`、Git LFS Batch API 与 NDJSON Commit 流）。
- 对上游原生适配 2025–2026 Hugging Face **Xet / CAS-Bridge** 跨域多跳签名重定向机制，并支持 Hugging Face、ModelScope（魔搭）与上级/异地 NeoHub 之间的无缝故障切换（Failover）。

---

## 二、文档全景导航

```mermaid
flowchart TB
    D01["01. 行业调研、MatrixHub 拆解与前端选型"] --> D02["02. 系统总体架构、技术栈与工程结构"]
    D02 --> D03["03. PostgreSQL + SQLite 双数据库兼容设计"]
    D02 --> D04["04. CAS 存储引擎、Singleflight 流式缓存与 HF 协议"]
    D03 --> D05["05. NeoStor 多站点集成契约与 M1-M4 研发路线图"]
    D04 --> D05
    D05 --> D06["06. M0-M4 完整工程开发计划与验收 Checklist"]
    D06 --> D07["07. 快速入门指南：控制台初始化、HF 认证上传下载与 NeoStor 对接"]
    D07 --> D08["08. neohub CLI 下载安装与基本使用（一键安装脚本）"]
```

| 章节 | 文档路径 | 核心议题 | 关键产出物 |
| :--- | :--- | :--- | :--- |
| **第 1 篇** | **[01-research-and-positioning.md](01-research-and-positioning.md)** | Token 工厂双模式痛点、DaoCloud `d.run` 五层架构拆解、MatrixHub 对标分析、Rust 重构代差优势、纯 Rust 前端框架选型 | 控制面/数据面边界定义、`Dioxus 0.7 Fullstack` vs `NSH 0.11` 对比决策矩阵 |
| **第 2 篇** | **[02-architecture-and-tech-stack.md](02-architecture-and-tech-stack.md)** | 单二进制总体分层架构、Axum 路由物理分流、核心 Crate 版本与理由、Cargo Workspace 划分、双部署拓扑 | 系统总体架构图、Crate 选型矩阵、Workspace 目录规范、单机与 IDC HA 部署拓扑 |
| **第 3 篇** | **[03-database-dual-backend.md](03-database-dual-backend.md)** | 双数据库业务价值、`enum DbPool` vs `sqlx::Any`、SQLite WAL 读写池硬化、跨方言统一范式、核心数据模型 | 双端无锁任务抢占 SQL、双迁移树 CI 规范、12 张核心表完整 Schema 与索引设计 |
| **第 4 篇** | **[04-storage-and-hf-protocol.md](04-storage-and-hf-protocol.md)** | 两级扇出 CAS 布局与 LRU GC、16 MiB Chunk Bitmap 边拉边发流式穿透、纯 Rust 模型探针、HF 全量 API 与 Xet 代理 | Singleflight 时序图、`safetensors`/`GGUF` 显存估算模型、HF 下载/上传 HTTP 协议详表 |
| **第 5 篇** | **[05-neostor-integration-and-roadmap.md](05-neostor-integration-and-roadmap.md)** | `NeoStor` 中心控制面与多站点（模拟示例 `dc-east`/`dc-west`/`dc-global`）协同接口、运行时环境变量注入、可观测指标、分阶段里程碑 | 管理 REST API 契约、Prometheus `/metrics` 指标字典、M1–M4 工程实施路线图 |
| **第 6 篇** | **[06-development-plan.md](06-development-plan.md)** | M0–M4 逐阶段模块/文件清单、双库 CI 与 Mock HF/Xet 测试策略、并发压测门禁与新研发会话交接纪律 | 可直接按 `[ ]` 勾选推进的全周期可执行工程开发清单 |
| **第 7 篇** | **[07-quickstart-and-integrations.md](07-quickstart-and-integrations.md)** | 控制台初始化与账号安全、HF CLI (`hf`)/SDK/vLLM/SGLang 认证上传下载、`NeoStor` 控制面对接闭环 | 开箱即用命令手册、上传下载与推理引擎配置、NeoStor 集成 API 实战示例 |
| **第 8 篇** | **[08-cli-installation-and-usage.md](08-cli-installation-and-usage.md)** | `neohub` CLI 一键安装（`curl \| sh`）与手动安装、`neohub update` 自更新、认证配置、常用命令速查、stdio/HTTP MCP 接入与排障 | 可复制安装命令、环境变量说明、运维 Cheat Sheet、Agent MCP 配置示例 |

---

## 三、分角色推荐阅读路径

- **快速上手 / 算法与运维工程师**：直接阅读 **[07 快速入门指南](07-quickstart-and-integrations.md)** 与 **[08 CLI 安装与使用](08-cli-installation-and-usage.md)**，10 分钟完成服务端启动、控制台初始化、`neohub` CLI 安装、Hugging Face `hf` 上传下载与推理引擎接入。
- **架构师 / 技术负责人**：建议优先阅读 **[01 调研与定位](01-research-and-positioning.md)** → **[02 总体架构](02-architecture-and-tech-stack.md)** → **[05 平台集成与路线图](05-neostor-integration-and-roadmap.md)**，快速把握系统边界、技术选型依据与多机房落地路径。
- **存储、网络与协议核心研发**：重点研读 **[02 总体架构](02-architecture-and-tech-stack.md)** → **[04 CAS 存储与 HF 协议规范](04-storage-and-hf-protocol.md)**，掌握 Singleflight 16 MiB 分块位图状态机、Range 206 热路径及 HF Xet 重定向鉴权剥离细节。
- **数据库、控制面与全栈 UI 研发**：重点研读 **[01 前端选型章节](01-research-and-positioning.md)** → **[03 双数据库兼容设计](03-database-dual-backend.md)**，落地 `crates/db` Repository 抽象、SQLite 读写分离池与 `Dioxus 0.7` 管理控制台。
- **算力平台集成研发 / SRE 运维工程师**：重点研读 **[07 快速入门与 NeoStor 对接](07-quickstart-and-integrations.md)** → **[05 NeoStor 集成与监控指标](05-neostor-integration-and-roadmap.md)**，对接预热 API、短效令牌签发与 Prometheus 告警面板。

---

**导航**：[返回项目主页 (`../README.md`)](../README.md) · [快速入门指南 →](07-quickstart-and-integrations.md) · [01. 行业调研与定位 →](01-research-and-positioning.md)
