# 02. 系统总体架构、技术栈与单二进制工程结构

> **文档摘要**：本文定义 `NeoHub` 单二进制全栈系统的分层架构、进程内控制面与零拷贝数据面路由隔离机制、核心 Rust Crate 选型矩阵、Cargo Workspace 模块边界以及从“单机边缘节点”到“核心 IDC 多副本高可用集群”的两种标准部署拓扑。

---

## 一、系统总体架构

`NeoHub` 将 Web 管理控制台、平台编排管理接口、Hugging Face 兼容高速数据面以及后台预热/复制/GC 引擎统一收敛在单一 Rust 进程内，通过模块分层与 `Axum 0.8` 顶层无锁路由分流实现职责隔离。

```mermaid
flowchart TB
    subgraph Clients["客户端与上游调用方"]
        GPU["GPU 推理集群 (vLLM / SGLang / Dynamo)"]
        SDK["开发者工具 (hf CLI / huggingface_hub / git-lfs)"]
        BROWSER["管理员浏览器 (Web Console SSR + WASM)"]
        NEOSTOR["NeoStor 中心控制面 (预热下发 / 状态巡检 / Token 签发)"]
    end

    subgraph Binary["NeoHub 单二进制核心进程 (Axum 0.8 + Tokio)"]
        ROUTER["Axum 0.8 顶层协议分流路由器 (支持单端口合并或管理/数据双端口隔离)"]

        subgraph CP["控制面 (Control Plane)"]
            DIOXUS["Dioxus 0.7 Fullstack (SSR 渲染 / WASM 静态资源 / #[server] RPC)"]
            ADMIN["平台集成 REST API (/api/v1/admin/*) & Prometheus (/metrics)"]
        end

        subgraph DP["零拷贝 HF 数据面 (Zero-Copy HF Data Plane)"]
            HFMETA["HF 元数据与鉴权层 (/api/models/* · /api/datasets/* · /api/whoami-v2)"]
            RESOLVE["流式下载热路径 (/{ns}/{repo}/resolve/{rev}/{*path} · Range 206)"]
            UPLOAD["私有权重上传层 (Git LFS Batch API · Stream PUT · Commit NDJSON)"]
            SF["Singleflight + 16MiB Chunk Bitmap 流式穿透协调器"]
            INSPECT["纯 Rust Safetensors / GGUF 流式头部解析器"]
        end

        subgraph BG["后台常驻工作引擎 (Background Workers)"]
            SYNCW["异步同步与预热调度器 (Multi-Upstream Failover / 断点续传)"]
            GCW["高低水位线 LRU 垃圾回收器 (Pin 保护 / 孤儿 Staging 清理)"]
            STATW["访问热度微批刷盘器 (合并 last_accessed_at 写入)"]
        end
    end

    subgraph Persistence["双数据库与多后端 CAS 存储底座"]
        DBLAYER["双数据库抽象层 (crates/db: enum DbPool)"]
        PG["PostgreSQL 15+ (IDC 多副本高可用 / SKIP LOCKED 队列)"]
        SQLITE["SQLite 3 WAL (单机边缘零依赖 / 读写分离连接池)"]

        STORLAYER["多存储后端 CAS 引擎 (crates/storage: Apache OpenDAL)"]
        NVME["本地高速磁盘 (Local NVMe RAID / 本地二级读缓存)"]
        NFS["共享文件系统 (NFSv4 / Lustre / GPFS)"]
        S3["S3 兼容对象存储 (RustFS / MinIO / Ceph RGW)"]
    end

    subgraph Upstreams["外部上游源与对等站点"]
        UP_HF["Hugging Face Hub (原生适配 Xet / CAS-Bridge 多跳签名重定向)"]
        UP_MS["ModelScope 魔搭社区 (国内高速镜像源)"]
        UP_PEER["Peer NeoHub (中心仓或异地机房站点实例)"]
    end

    GPU -->|"HF_ENDPOINT 10G-100G 并发拉取"| ROUTER
    SDK -->|"拉取 / LFS 上传"| ROUTER
    BROWSER -->|"HTTPS 访问控制台"| ROUTER
    NEOSTOR -->|"REST API 管理调用"| ROUTER

    ROUTER --> DIOXUS
    ROUTER --> ADMIN
    ROUTER --> HFMETA
    ROUTER --> RESOLVE
    ROUTER --> UPLOAD

    RESOLVE --> SF
    UPLOAD --> INSPECT
    SF --> INSPECT

    DIOXUS --> DBLAYER
    ADMIN --> DBLAYER
    HFMETA --> DBLAYER
    UPLOAD --> DBLAYER
    BG --> DBLAYER

    DBLAYER --> PG
    DBLAYER --> SQLITE

    SF <--> STORLAYER
    UPLOAD --> STORLAYER
    GCW --> STORLAYER
    SYNCW --> SF

    STORLAYER --> NVME
    STORLAYER --> NFS
    STORLAYER --> S3

    SF -->|"冷缓存单流回源 / 多源自动容灾"| UP_HF
    SF -->|"回退拉取"| UP_MS
    SF <-->|"跨站点增量复制"| UP_PEER
```

---

## 二、进程内控制面与数据面路由物理隔离机制

在单二进制架构下，防止 Web UI 渲染或后台管理请求与 100Gbps 模型下载流互相干扰的核心在于 **`Axum 0.8` 路由树的分层挂载与独立 `Tower` 中间件栈**。

### 2.1 路由优先级与中间件边界

```rust
// 顶层路由组装架构示意 (crates/app/src/server.rs)
pub fn build_app_router(state: AppState, dioxus_cfg: ServeConfig) -> axum::Router {
    // 1. 零拷贝 HF 数据面路由：禁用 Body 大小限制，严禁挂载任何全量缓冲中间件
    let hf_data_router = crates::hf_api::router(state.clone())
        .layer(DefaultBodyLimit::disable())
        .layer(TraceLayer::new_for_http()); // 仅记录轻量 Span 与字节计数指标

    // 2. 平台管理与可观测 API 路由（供 NeoStor 控制面与 Prometheus 调用）
    let admin_api_router = crates::app::admin_api::router(state.clone())
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024)); // 限制 16 MiB JSON 报文

    // 3. 顶层合并：精确匹配的数据面与管理 API 优先，其余路径交由 Dioxus 0.7 Fullstack 处理
    axum::Router::new()
        .merge(hf_data_router)
        .nest("/api/v1/admin", admin_api_router)
        .route("/metrics", get(metrics_handler))
        .route("/healthz", get(healthz_handler))
        .serve_dioxus_application(dioxus_cfg, crate::ui::App)
        .with_state(state)
}
```

> [!TIP]
> **可选双监听端口模式（Dual-Listener Mode）**：在金融或大型多租户算力机房中，NeoHub 支持在配置文件中同时开启 `data_listen = "0.0.0.0:8080"`（仅挂载 `hf_data_router`，面向 GPU 计算内网 VLAN 开放）与 `admin_listen = "0.0.0.0:9090"`（挂载 Dioxus Web UI、`/api/v1/admin` 与 `/metrics`，仅面向运维管理网与 `NeoStor` 控制面开放），在同一进程内实现网络平面级的物理安全隔离。

### 2.2 关键数据流零拷贝设计准则

1. **禁止整包读入内存**：无论是下游拉取 40 GB 单文件 GGUF，还是客户端通过 Git LFS `PUT` 上传数十 GB 权重，一律采用 `axum::body::Body::from_stream` / `Body::into_data_stream` 配合固定大小（如 `256 KiB` ~ `1 MiB`）环形流式块直传。
2. **避免命名空间路由冲突**：Dioxus Web 控制台的前端页面路由统一收敛在明确前缀下（如 `/-/dashboard`、`/-/models/{ns}/{repo}`、`/-/sync-jobs`、`/-/settings` 或根路径 `/`），彻底避开 Hugging Face 协议占用的 `/{namespace}/{repo}/resolve/{rev}/{*path}`、`/api/models/*`、`/api/datasets/*` 与 `/{namespace}/{repo}.git/info/lfs/*` 路径空间。
3. **独立阻塞 I/O 与计算隔离**：`SHA-256` / `BLAKE3` 校验和计算开销极低（现代 x86_64 SHA-NI / AVX-512 指令集单核吞吐可达 2~6 GB/s），对于超大高并发校验块可按需交由受控线程池处理，绝不饥饿 `tokio` 核心网络 Reactor 线程。

---

## 三、核心技术栈与 Crate 选型矩阵

NeoHub 严选经过大规模生产验证的纯 Rust 生态组件，杜绝引入 C/C++ OpenSSL 动态链接地狱（全面采用 `rustls`），确保静态编译（如 `x86_64-unknown-linux-musl` 或低版本 `glibc`）开箱即用。

| 架构分层 | Crate 名称 | 推荐版本 | 选型理由与工程职责 |
| :--- | :--- | :--- | :--- |
| **HTTP 与异步运行时** | `tokio` | `1.43+` | 业界标准异步多线程工作窃取运行时，驱动高并发网络流与异步文件 I/O |
| **Web 路由框架** | `axum` | `0.8` | 基于原生路径语法（`/{*path}`）、零宏运行时开销，与 `hyper 1.x` 流式 `Body` 及 `Dioxus 0.7` 原生无缝兼容 |
| **HTTP 中间件栈** | `tower` / `tower-http` | `0.5` / `0.6` | 提供流式超时控制、并发限流、压缩（仅针对 JSON 元数据）、CORS 与请求追踪 |
| **纯 Rust 全栈 UI** | `dioxus` | `0.7` | 启用 `fullstack`、`router`、`web`、`server` 特性，实现 SSR + WASM 同构 Web 控制台与 `#[server]` 类型安全 RPC |
| **上游 HTTP 客户端** | `reqwest` | `0.12` | 启用 `rustls-tls`、`stream`、`http2`；利用自定义 `redirect::Policy` 精细处理 HF **Xet / CAS-Bridge** 跨域重定向凭证剥离与多源连接池复用 |
| **统一存储抽象层** | `opendal` | `0.52+` | Apache 顶级项目，一套异步流式 Reader/Writer API 统一适配本地 NVMe (`fs`)、NFS 以及 `RustFS` / `MinIO` / AWS S3 (`s3`) |
| **双数据库驱动** | `sqlx` | `0.8` | 纯异步编译期/运行时类型安全 SQL 引擎，同时启用 `postgres` 与 `sqlite` 原生驱动特性及内嵌 `migrate!` 引擎 |
| **内容寻址与分块校验** | `sha2` + `blake3` | `0.10` / `1.6+` | `sha2`（启用硬件指令加速）生成与 Hugging Face Git LFS 完全兼容的 `SHA-256` OID；`blake3` 用于 16 MiB 内部分块高速完整性校验 |
| **模型元数据解析** | `safetensors` | `0.5+` | Hugging Face 官方纯 Rust 库，`SafeTensors::read_metadata` 仅读取文件头部字节即可零拷贝解析全部张量 Shape 与 Dtype（另配合轻量自研 `gguf` Header 解析模块） |
| **有序全局唯一主键** | `uuid` | `1.12+` | 启用 `v7` 与 `serde` 特性，生成基于毫秒时间戳单调递增的 UUIDv7，保证 PG `UUID` 与 SQLite `TEXT` B-Tree 索引顺序追加零碎片 |
| **密码学与鉴权安全** | `argon2` + `hmac` | `0.5` / `0.12` | `argon2` (Argon2id) 保护本地管理员及用户密码哈希；`SHA-256` 快速校验高频请求中的 `nh_...` Bearer Access Token |
| **并发原语** | `dashmap` + `bitvec` | `6.1+` / `1.0` | `DashMap` 管理全局活跃 `InflightTransfer` Singleflight 注册表；`BitVec` 紧凑维护百 GB 文件的 16 MiB 分块完成位图 |
| **可观测性与指标** | `metrics` + `metrics-exporter-prometheus` | `0.24` / `0.16` | 无锁原子计数器暴露 `/metrics` Prometheus 标准指标，配合 `tracing` 结构化日志输出 |
| **配置管理与 CLI** | `clap` + `figment` (或 `toml`) | `4.5+` | 支持单二进制命令行子命令（`neohub-server serve`、`neohub-server bundle export/import`、`neohub-server gc`）及 TOML + 环境变量分层覆盖配置 |
| **二期原生 Git 扩展（可选）** | `gix` (`gitoxide`) | `0.70+` | 纯 Rust Git 实现；一期 99% 场景通过 HF HTTP API + LFS Batch 满足，二期若需兼容裸 `git clone http://...` Smart HTTP 协议可无外部 `git` 进程按需引入 |

---

## 四、Cargo Workspace 单二进制工程目录结构

为了确保前端 `wasm32-unknown-unknown` 编译目标与后端原生服务端编译目标干净分离、增量编译极速完成，项目采用模块化 **Cargo Workspace** 结构：

```text
neohub/
├── Cargo.toml                      # Workspace 根配置，统一锁定依赖版本与 LTO Release Profile
├── Dioxus.toml                     # Dioxus 0.7 构建、TailwindCSS 静态资源与 Fullstack 配置
├── README.md
├── LICENSE                         # MIT License
├── docs/                           # 架构设计与协议规范文档套件
│   ├── README.md
│   ├── 01-research-and-positioning.md
│   ├── 02-architecture-and-tech-stack.md
│   ├── 03-database-dual-backend.md
│   ├── 04-storage-and-hf-protocol.md
│   └── 05-neostor-integration-and-roadmap.md
├── migrations/                     # 编译期嵌入二进制的双数据库迁移脚本树
│   ├── postgres/
│   │   └── 0001_initial_schema.sql
│   └── sqlite/
│       └── 0001_initial_schema.sql
└── crates/
    ├── types/                      # [前后端共享纯数据层] 零 I/O 依赖，同时编译至 Native 与 WASM
    │   └── src/
    │       ├── lib.rs
    │       ├── models.rs           # Repository, Revision, Blob, SyncJob, Project, ModelMeta 等领域结构
    │       ├── api.rs              # NeoStor 管理 REST DTO 与 HF 协议响应 JSON 结构
    │       └── error.rs            # 统一业务错误码枚举
    ├── db/                         # [双数据库持久化层] 仅服务端编译
    │   └── src/
    │       ├── lib.rs
    │       ├── pool.rs             # enum DbPool { Postgres(PgPool), Sqlite(SqlitePools) } 与 WAL 硬化初始化
    │       ├── migrate.rs          # 按连接类型自动执行内嵌 PG 或 SQLite 迁移
    │       └── repos/              # 领域 Repository 实现 (users, projects, repos, blobs, sync_jobs, audit)
    ├── storage/                    # [CAS 存储与流式穿透引擎层] 仅服务端编译
    │   └── src/
    │       ├── lib.rs
    │       ├── cas.rs              # OpenDAL 多后端封装、两级扇出路径、Staging 原子提交与 SHA-256 校验
    │       ├── singleflight.rs     # InflightRegistry + 16MiB Chunk Bitmap + watch 广播边拉边发管道
    │       ├── inspector.rs        # 纯 Rust safetensors 与 GGUF 流式头部元数据解析与显存估算
    │       └── gc.rs               # 高低水位线 LRU 回收与 Pin 免淘汰保护
    ├── hf-api/                     # [Hugging Face 协议数据面层] 仅服务端编译
    │   └── src/
    │       ├── lib.rs
    │       ├── router.rs           # HF 兼容路由表组装与 Bearer Token 鉴权提取器
    │       ├── metadata.rs         # /api/whoami-v2, /api/models/{ns}/{repo}, /tree/{rev}
    │       ├── resolve.rs          # HEAD/GET /{ns}/{repo}/resolve/{rev}/{*path}, RFC 9110 Range 206, S3 307 可选直连
    │       ├── lfs.rs              # Git LFS Batch API 与大文件流式 PUT 上传接收
    │       ├── commit.rs           # HF Commit NDJSON 流解析与原子 Revision 提交
    │       └── upstream.rs         # 上游客户端：HF Xet / CAS-Bridge 重定向凭证剥离与多源回退
    ├── sync/                       # [异步同步、预热与离线包引擎层] 仅服务端编译
    │   └── src/
    │       ├── lib.rs
    │       ├── worker.rs           # 基于 DB 原子抢占的无 Redis 后台任务消费循环与心跳续约
    │       ├── prewarm.rs          # 整仓或按 allow_patterns 并发分片预热拉取
    │       ├── replication.rs      # 跨机房 Peer NeoHub 增量比对与断点续传同步
    │       └── bundle.rs           # 涉密离线环境 Air-Gapped Tar/Zstd + Manifest 导出与校验导入
    └── app/                        # [单二进制入口与 Dioxus 0.7 全栈控制台]
        └── src/
            ├── main.rs             # CLI 入口 (serve / gc / bundle / token)，服务端整合所有子系统启动
            ├── config.rs           # TOML + ENV 配置解析校验
            ├── admin_api.rs        # /api/v1/admin/* (对接 NeoStor 控制面) 与 /metrics 端点
            ├── server_fns.rs       # Dioxus #[server] RPC 函数（直接调用 crates/db 与 crates/sync）
            └── ui/                 # Dioxus 0.7 RSX 页面组件 (仪表盘、模型浏览器、Model Card、同步队列、RBAC)
```

### Workspace 依赖有向无环图（DAG）铁律

- `crates/types` **严禁依赖** `tokio`、`sqlx`、`opendal`、`axum` 等任何带系统级 I/O 的库，保持 100% `wasm32-unknown-unknown` 纯净兼容。
- `crates/db` 与 `crates/storage` 仅依赖 `crates/types`，彼此解耦，方便独立编写高覆盖率单元测试与内存集成测试。
- `crates/hf-api` 与 `crates/sync` 组合调用 `crates/db` 与 `crates/storage`。
- `crates/app` 在 `#[cfg(feature = "server")]` 条件编译下拼装整个后端，在 `#[cfg(feature = "web")]` 下仅编译 `crates/types` + `ui/` + `server_fns` 客户端桩代码为轻量 WASM 包。

---

## 五、两种标准生产部署拓扑

同一份 `neohub` 编译二进制无需重新编译，仅通过不同配置即可适配从单台边缘服务器到大型智算中心的高可用架构。

### 5.1 模式 A：单机 / 边缘极简模式（Standalone Edge Mode）

**适用场景**：单台 8 卡 GPU 推理一体机、企业私有化 POC 环境、研发实验室缓存网关、断网涉密机房离线节点。

```mermaid
flowchart LR
    GPU["同机房 1~16 台 GPU 节点"] -->|"HTTP 内网直连 :8080"| NH["NeoHub 单容器 / Systemd 进程"]
    NH -->|"嵌入式读写分离池"| SQ["本地 SQLite (WAL 模式)"]
    NH -->|"直接文件 I/O"| DISK["本地 NVMe RAID 目录 (/data/neohub/cas)"]
    NH -.->|"可选公网出向"| UP["Hugging Face / ModelScope"]
```

**架构特征与配置示例**：
- **零外部服务依赖**：无需部署外部数据库或对象存储，单容器挂载一块大容量企业级 NVMe SSD（如 3.84TB / 7.68TB U.2 NVMe）即可提供 **3~6 GB/s** 以上的线速模型分发能力。

```toml
# /etc/neohub/standalone.toml
[server]
data_listen = "0.0.0.0:8080"
admin_listen = "0.0.0.0:8080" # 单端口同时提供 Web UI 与 HF 协议服务

[database]
url = "sqlite:///data/neohub/meta.db?mode=rwc"
sqlite_read_pool_size = 32

[storage]
backend = "fs"
fs_root = "/data/neohub/cas"
gc_high_watermark_pct = 85
gc_low_watermark_pct = 70

[[upstreams]]
name = "hf-official"
kind = "huggingface"
endpoint = "https://huggingface.co"
priority = 100
```

---

### 5.2 模式 B：IDC 生产高可用模式（IDC Production HA Mode）

**适用场景**：拥有数十至数百台 8 卡 H100/H200/A800 节点的核心算力集群（例如模拟多区域站点 `dc-east`、`dc-west`、`dc-global`），要求无单点故障（SPOF）、百 Gbps 级横向扩展聚合带宽与 PB 级模型库容量。

```mermaid
flowchart TB
    GPU["机房百节点 GPU 集群 (25GbE / 100GbE 内网)"] -->|"VIP / DNS 负载均衡"| LB["L4/L7 流式负载均衡 (LVS / HAProxy / Envoy)"]

    subgraph Stateless["NeoHub 无状态水平扩展实例组"]
        NH1["NeoHub Replica #1 (+ 本地 NVMe 二级热缓存)"]
        NH2["NeoHub Replica #2 (+ 本地 NVMe 二级热缓存)"]
        NH3["NeoHub Replica #N (+ 本地 NVMe 二级热缓存)"]
    end

    LB --> NH1
    LB --> NH2
    LB --> NH3

    NH1 --> PG["PostgreSQL 16 主从高可用集群 (共享元数据 & SKIP LOCKED 同步队列)"]
    NH2 --> PG
    NH3 --> PG

    NH1 <--> S3["机房内网高速对象存储集群 (RustFS / MinIO S3 持久化底座)"]
    NH2 <--> S3
    NH3 <--> S3
```

**架构特征与配置示例**：
- **无状态水平扩容**：多个 `neohub` 副本共享同一套 `PostgreSQL` 元数据库与机房内网高速 `RustFS / MinIO` S3 兼容存储集群，任一副本宕机不影响在线推理集群冷启动。
- **分层存储加速（Tiered NVMe Read Cache）**：每个 `neohub` 副本节点可配置本地 NVMe SSD 作为 S3 后端的只读热块缓存（或针对已 `ready` 的大 Blob 开启内网 S3 `307 Presigned URL` 直连卸载模式），将聚合出口带宽轻松推至 **100 Gbps+**。
- **多副本并发回源协调**：跨副本之间通过 PostgreSQL `blobs` 表的乐观状态锁（`storage_state = 'downloading'` + `owner_instance_id` + 心跳租约）或一致性哈希上游路由（在负载均衡层对 `/{namespace}/{repo}/resolve/*` 按 URI 一致性哈希分发至同一健康副本）最大化命中进程内 Singleflight 内存流式管道。

```toml
# /etc/neohub/idc-ha.toml
[server]
data_listen = "0.0.0.0:8080"   # 绑定机房计算存储高速内网
admin_listen = "0.0.0.0:9090"  # 绑定运维与控制面管理网

[database]
url = "postgres://neohub:SECRET@pg-ha.idc.internal:5432/neohub"
max_connections = 64

[storage]
backend = "s3"
s3_endpoint = "http://rustfs.idc.internal:9000"
s3_bucket = "neohub-cas"
s3_region = "idc-local"
# 节点本地 NVMe 二级热读缓存 + 流式回源 Staging 盘
local_cache_dir = "/nvme0/neohub-tier-cache"
local_cache_max_bytes = 3298534883328 # 3 TiB
enable_s3_presigned_redirect = false  # 设为 true 时已就绪大文件可 307 卸载至内网 RustFS

[[upstreams]]
name = "peer-hub-primary"
kind = "neohub"
endpoint = "http://neohub.core-hub.internal:8080"
priority = 200

[[upstreams]]
name = "modelscope-cn"
kind = "modelscope"
endpoint = "https://modelscope.cn"
priority = 150

[[upstreams]]
name = "hf-global"
kind = "huggingface"
endpoint = "https://huggingface.co"
priority = 100
```

---

**导航**：[← 上一篇：01. 生态调研与前端选型](01-research-and-positioning.md) · [文档目录](README.md) · [下一篇：03. PostgreSQL + SQLite 双数据库兼容设计 →](03-database-dual-backend.md)
