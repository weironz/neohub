# 06. 完整工程开发计划与里程碑验收清单（M0 – M4 Executable Plan）

> **文档摘要**：本文是 **NeoHub** 从空仓库启动到生产级多机房交付的**全周期可执行研发计划**，将 [01–05 设计规范](README.md) 拆解为按 Crate、模块、文件路径与自动化测试门禁组织的逐项任务清单（Checklist），供研发工程师或云端智能体研发会话直接按里程碑顺序推进落地。

---

## 一、研发节奏总览与里程碑依赖图

```mermaid
flowchart LR
    M0["M0: Workspace 脚手架 + 双库 CI 基线"] --> M1["M1: 双数据库 + OpenDAL CAS + HF/Xet 拉取 MVP"]
    M1 --> M2["M2: Singleflight 16MiB 边拉边发 + 模型探针 + LRU GC + Dioxus 控制台"]
    M2 --> M3["M3: Git LFS / Commit 私有上传 + 多租户 RBAC/Token + 审计与监控"]
    M3 --> M4["M4: 多源自动容灾 + 跨机房复制 + 离线 Bundle + Docker/NeoStor 联调"]
```

| 里程碑 | 阶段目标 | 核心可运行产出 | 当前状态 |
| :--- | :--- | :--- | :--- |
| **M0 · 工程基线** | 6-Crate Workspace 骨架、配置解析、双数据库测试夹具与 GitHub Actions CI | `cargo check/test/clippy` 全绿；`neohub-server --version` 与 `/healthz` 可启动 | `[x]` 已完成 |
| **M1 · 拉取代理 MVP** | `PostgreSQL + SQLite` 双擎仓储、`OpenDAL` CAS 存储、HF 元数据与 `Range 206` 下载代理（含 Xet 重定向适配） | 单二进制配置 `HF_ENDPOINT` 后，支持 `hf download`、`vLLM`、`SGLang` 穿透拉取与二次内网命中 | `[x]` 已完成 |
| **M2 · 流式穿透与全栈 UI** | Singleflight + 16 MiB 分块位图边拉边发、纯 Rust `safetensors`/`GGUF` 解析、高低水位线 LRU GC、`Dioxus 0.7` 管理界面 | 32+ 节点并发冷启动仅 1 条回源流实时分发；Web 控制台可视化查看命中率、模型卡片、张量显存估算与手动预热 | `[x]` 已完成 |
| **M3 · 私有仓库与治理** | Git LFS Batch API + Commit NDJSON 上传、Project/RBAC/Scoped Token 鉴权、审计日志、Prometheus `/metrics` | 支持 `hf upload` 推送百 GB 私有微调权重、跨仓 CAS 秒传去重、多租户权限隔离与 Prometheus 监控采集 | `[x]` 已完成 |
| **M4 · 多站点协同与交付** | 多上游自动 Failover、跨机房断点续传复制、离线 Bundle 导出导入、`/api/v1/admin/*` 全套接口、Docker/Compose 发行包与 `NeoStor` 联调 | 生产多架构容器镜像、开箱即用 Compose 模板，以及与 `NeoStor` 模拟三站点（`dc-east` / `dc-west` / `dc-global`）联动验收 | `[x]` 已完成 |

---

## 二、逐里程碑模块拆解、文件清单与验收门禁

### Milestone 0 (M0)：Cargo Workspace 脚手架、配置体系与双数据库 CI

#### 1. 代码模块与文件清单
- [x] **根工程与构建门禁**：
  - `Cargo.toml`（Workspace 统一管理 `tokio`、`axum 0.8`、`dioxus 0.7`、`sqlx 0.8`、`opendal`、`reqwest`、`dashmap`、`sha2`、`uuid`、`tracing`、`clap`、`figment`/`toml` 版本；强制开启 `rustls` `ring` 后端避免多依赖 TLS Provider 冲突）
  - `rust-toolchain.toml`、`Justfile`（定义 `just fmt`、`just clippy`、`just test-sqlite`、`just test-pg`、`just build-release`）
  - `.github/workflows/ci.yml`（矩阵运行 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、SQLite 内存/临时文件全量单测、PostgreSQL Service Container 全量集成测试）
- [x] **`crates/types`（共享领域模型与配置定义）**：
  - `crates/types/src/config.rs`：支持 TOML 配置文件 + `NEOHUB_*` 环境变量 + CLI 参数三层覆盖（监听地址、数据库 URL、存储后端配置、上游源列表、GC 水位线、管理员引导 Token）
  - `crates/types/src/error.rs`：统一错误枚举 `NeoHubError`，映射标准 Hugging Face 兼容 JSON 错误响应与 HTTP 状态码（`401`、`403`、`404`、`416 Range Not Satisfiable`、`429`、`502`）
  - `crates/types/src/models.rs`：`RepoKind`（`model` / `dataset` / `space`）、`BlobState`、`CacheStatus`、`ModelInspectMeta`、UUIDv7 生成辅助函数

#### 2. M0 验收门禁（DoD）
- [x] `cargo clippy --workspace --all-targets -- -D warnings` 零警告通过；
- [x] `neohub-server serve` 可分别用最小 SQLite 参数与配置文件启动，`GET /healthz` 返回版本、数据库方言与存储后端就绪状态。

---

### Milestone 1 (M1)：双数据库引擎 + OpenDAL CAS 存储 + HF 透明拉取代理 MVP

> 对齐设计文档：[03. 双数据库兼容设计](03-database-dual-backend.md) · [04. CAS 存储与 HF 协议规范](04-storage-and-hf-protocol.md)

#### 1. 代码模块与文件清单
- [x] **`migrations/postgres/` 与 `migrations/sqlite/`（首版对齐 Schema）**：
  - `0001_initial_schema.sql`：创建核心表 `upstreams`、`projects`、`repositories`、`revisions`、`repo_files`、`blobs`、`blob_chunks`、`sync_jobs`、`users`、`project_members`、`access_tokens`、`audit_events` 及完整索引。
- [x] **`crates/db`（原生双数据库引擎层）**：
  - `crates/db/src/pool.rs`：实现 `enum DbPool { Postgres(PgPool), Sqlite { reader: SqlitePool, writer: SqlitePool } }`；SQLite 连接钩子强制执行 `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 10000;`，写池 `max_connections = 1` 串行化写入。
  - `crates/db/src/migrate.rs`：启动时根据连接池类型自动执行对应方言迁移目录。
  - `crates/db/src/repos/{blobs,repositories,upstreams}.rs`：双引擎仓储实现，封装 Blob 引用注册、Revision/文件树快照缓存读写与 `last_accessed_at` / `download_count` 内存缓冲批量刷盘器。
- [x] **`crates/storage`（OpenDAL CAS 存储底座）**：
  - `crates/storage/src/cas.rs`：基于 `opendal::Operator` 构建 `fs`（本地 NVMe / NFS）与 `s3`（`RustFS` / `MinIO`）后端；实现两级扇出路径 `blobs/sha256/{0..2}/{2..4}/{sha256}` 与临时写入区 `staging/{upload_id}.part`。
  - `crates/storage/src/reader.rs`：支持任意 `[start, end]` 字节区间的零拷贝流式读取（`AsyncRead` / `Stream<Item = Result<Bytes>>`）及可选的 S3 预签名 `307 Temporary Redirect` 卸载开关。
  - `crates/storage/src/writer.rs`：流式写入的同时增量计算 `SHA-256`，摘要校验一致后原子 `rename` / 提交至正式 CAS 路径。
- [x] **`crates/hf-api`（Hugging Face 只读下载与 Xet 重定向适配层）**：
  - `crates/hf-api/src/upstream_client.rs`：**定制化重定向策略（核心防坑点）**——请求上游 `huggingface.co` 时携带上游凭证，但当收到 `302/307` 跨域跳转至 `cas-bridge.xethub.hf.co` / CloudFront / S3 签名地址时，**自动剥离外层 `Authorization` 头**，防止签名存储桶因双重鉴权返回 `400/403`。
  - `crates/hf-api/src/metadata.rs`：实现 `GET /api/{models,datasets}/{ns}/{repo}`、`GET /api/{models,datasets}/{ns}/{repo}/revision/{rev}`、`GET /api/{models,datasets}/{ns}/{repo}/tree/{rev}/{*path}`，支持在线缓存刷新与上游离线时的本地快照降级（Stale-if-Error）。
  - `crates/hf-api/src/resolve.rs`：实现 `HEAD` 与 `GET /{ns}/{repo}/resolve/{rev}/{*path}`（及 `/datasets/...` 前缀）：
    - 精确返回 `X-Repo-Commit`、`X-Linked-Etag`、`X-Linked-Size`、`ETag`、`Accept-Ranges: bytes`；
    - 完整解析 RFC 9110 `Range: bytes=start-end` / `bytes=start-` / `bytes=-suffix`，返回 `206 Partial Content` + `Content-Range`，越界返回 `416`。
- [x] **`crates/app`（单二进制入口与顶层路由组装）**：
  - `crates/app/src/main.rs`：构建物理隔离中间件的 `Axum 0.8` 顶层 Router（数据面关闭 `DefaultBodyLimit` 全量缓冲，开启高吞吐流式传输与优雅停机 ` graceful_shutdown`）。

#### 2. M1 验收门禁（DoD）
- [x] **双数据库一致性单测**：同一套 Repository 测试用例在 SQLite 与 PostgreSQL 下 100% 通过，Schema 表名与语义对齐检查通过。
- [x] **Mock HF + Xet 协议回归测试**：内置本地 Mock Upstream（模拟标准 LFS 与 Xet `cas-bridge` 302 跨域跳转、上游断网降级、多段 Range 请求），验证鉴权剥离、`206 Partial Content` 字节级一致与 SHA-256 损坏自动拦截。
- [x] **真客户端冒烟**：设置 `HF_ENDPOINT=http://127.0.0.1:8080` 后，使用 Python `huggingface_hub.snapshot_download` 与 `hf_transfer` 多线程并发拉取真实开源小模型（如 `Qwen/Qwen2.5-0.5B-Instruct`），首次穿透落盘、二次拉取零上游请求 100% 本地命中。

---

### Milestone 2 (M2)：Singleflight 16 MiB 流式穿透引擎 + 纯 Rust 模型探针 + LRU GC + Dioxus 0.7 控制台

> 对齐设计文档：[01. 前端框架选型](01-research-and-positioning.md) · [02. 总体架构](02-architecture-and-tech-stack.md) · [04. Singleflight 与模型探针](04-storage-and-hf-protocol.md)

#### 1. 代码模块与文件清单
- [x] **`crates/storage/src/singleflight.rs`（并发合并与边拉边发核心引擎）**：
  - 全局 `DashMap<Sha256Hash, Arc<InFlightDownload>>` 协调器，固定 `CHUNK_SIZE = 16 MiB`。
  - **Leader 任务**：单流（或可控多 Range 分块）从上游拉取写入 `staging/{sha256}.part`，每写完一个 16 MiB 分块即置位原子 `ChunkBitmap`、异步更新 `blob_chunks` 持久化位图并通过 `tokio::sync::watch::Sender` 广播最新进度；进程意外重启后可根据 `blob_chunks` 从断点分块发送 `Range` 续传，无需重拉已落盘的数十 GB 数据。
  - **Follower 流**：后续 1..N 个并发客户端请求同一 `sha256`（含起始偏移落入顺序区间的请求）直接订阅 `watch::Receiver`，已就绪分块立即从本地 `staging` 文件流式直读发送给下游 GPU 节点，未就绪分块异步挂起等待唤醒，实现真正的**“一次回源、全机房实时边拉边发”**。
- [x] **`crates/storage/src/inspector.rs`（零 Python 纯 Rust 模型元数据探针）**：
  - **`safetensors` 流式头解析**：仅读取前 8 字节 `u64`（严格限制 `header_len <= 64 MiB` 防恶意头部内存炸弹）及后续 JSON Header，统计全部张量 `shape` 乘积与 `dtype`（`BF16`、`F16`、`F8_E4M3`、`I8`、`I4`、`F32`）字节占比；支持自动聚合分片索引 `model.safetensors.index.json`。
  - **`GGUF` 二进制头解析**：解析 Magic `GGUF`（v2/v3）、`tensor_count` 与 KV 元数据（`general.architecture`、上下文长度、量化类型如 `Q4_K_M`）。
  - **推理显存估算器**：按 $\text{VRAM}_{\text{rec}} = \lceil \text{WeightBytes} \times 1.20 \rceil$ 自动生成 `parameter_label`、`dominant_dtype` 与 `recommended_vram_gb` 落库至 `repositories.model_meta`。
- [x] **`crates/storage/src/gc.rs`（高低水位线 LRU 垃圾回收器）**：
  - 后台定时扫描存储池占用；当突破 `high_watermark_pct`（默认 `85%`）时，仅筛选 `is_pinned = false` 且当前无活跃读取句柄、无 `repo_files` 私有独占引用的冷缓存 Blob，按 `last_accessed_at ASC` 逐批安全淘汰直至回落到 `low_watermark_pct`（默认 `70%`）。
- [x] **`crates/sync/src/worker.rs`（数据库原生异步预热队列）**：
  - 实现无 Redis 双引擎原子抢占（PostgreSQL `FOR UPDATE SKIP LOCKED` / SQLite 单写池 `BEGIN IMMEDIATE` + `RETURNING`）、心跳续租、超时僵死任务自动回收与指数退避重试；支持按 `allow_patterns` / `ignore_patterns` 并发预热指定仓库并设置 `is_pinned = true`。
- [x] **`crates/app`（`Dioxus 0.7 Fullstack` 纯 Rust Web 管理控制台）**：
  - `crates/app/src/ui/` 组件树与 `crates/app/src/rpc.rs`（`#[server]` 控制面接口）：
    - **总览大盘（Dashboard）**：实时缓存命中率、累计节省公网带宽流量、存储池水位条、活跃回源/下发传输流监控；
    - **模型中心（Repositories）**：已缓存与私有模型卡片墙、多维搜索过滤、Model Card `README.md` 渲染、文件树与文件级缓存进度、张量精度与显存推荐画像卡片、一键 Pin/Unpin 与清理；
    - **同步与预热任务台（Sync Jobs）**：新建模型预热弹窗（支持 Glob 过滤，如仅拉 `*.safetensors` 跳过冗余 `*.bin`）、实时任务进度条、取消与失败重试；
    - **上游源状态页（Upstreams）**：配置 Hugging Face / ModelScope 镜像优先级、上游 Token 与连通性延迟探测。

#### 2. M2 验收门禁（DoD）
- [x] **高并发 Singleflight 压测用例**：启动 32 个并发异步客户端同时请求同一未缓存大文件（注入限速模拟跨国回源），断言上游 Mock Server **仅收到 1 次下载请求**、32 个客户端均在回源完成前持续收到流式分块且最终接收字节 SHA-256 100% 匹配。
- [x] **断点续传与 GC 单测**：模拟下载至 50% 中断重启，断言仅请求剩余字节区间；注入超水位测试数据，断言 `is_pinned = true` 的 Blob 永不被驱逐。
- [x] **模型探针单测**：使用真实构造的 `safetensors`（单文件 + 分片 index）与 `GGUF` 头字节夹具，断言参数量、主精度与显存估算准确且内存峰值 `< 16 MiB`。
- [x] **Dioxus 全栈构建验证**：`dx build --release`（或等效 SSR + WASM 静态资源嵌入构建）产出单一可执行文件，浏览器打开控制台所有交互页零报错。

---

### Milestone 3 (M3)：私有模型上传（Git LFS / Commit NDJSON）+ 多租户 RBAC + 审计与指标

> 对齐设计文档：[03. RBAC 与 Token 表结构](03-database-dual-backend.md) · [04. LFS 与 Commit 上传协议](04-storage-and-hf-protocol.md) · [05. Prometheus 指标契约](05-neostor-integration-and-roadmap.md)

#### 1. 代码模块与文件清单
- [x] **`crates/hf-api/src/auth.rs`（多租户认证与细粒度授权中间件）**：
  - 实现 `GET /api/whoami-v2`、本地用户密码（`argon2id`）登录会话与 `nh_` 前缀 Scoped Access Token（仅存 `SHA-256` 哈希，支持过期时间、公开缓存读取开关与按 `project` 绑定的 `read`/`write` 权限矩阵）。
  - 区分公开仓库（匿名或持 `public_proxy_read` Token 可读）与私有 Project（严格校验 `project_members` 四级角色：`viewer` / `developer` / `maintainer` / `admin` 及配额 `quota_bytes`）。
- [x] **`crates/hf-api/src/upload.rs`（完整 Hugging Face 私有推送协议栈）**：
  - `POST /api/repos/create` & `DELETE /api/repos/delete`：命名空间仓库生命周期管理。
  - `POST /api/{models,datasets}/{ns}/{repo}/preupload/{rev}`：根据文件体积与扩展名自动决策 `uploadMode: "lfs" | "regular"`。
  - `POST /{ns}/{repo}.git/info/lfs/objects/batch`（Git LFS Batch API）：校验 CAS 中是否已存在相同 `(oid, size)`——**若已存在则直接省略 `actions.upload` 实现跨租户/跨版本秒传去重**；若不存在则签发带 HMAC 时效签名的内部流式上传 URL。
  - `PUT /api/internal/lfs/objects/{oid}`：零缓冲流式写入 `staging`、边收边算 `SHA-256` 与模型头元数据，摘要不符立刻拒绝并清理临时文件。
  - `POST /api/{models,datasets}/{ns}/{repo}/commit/{rev}`：流式解析 `application/x-ndjson`（`header`、`file` base64/utf-8、`lfsFile` 指针、`deletedFile`），在数据库单事务内基于父 Commit 树生成新不可变 `commit_oid` 并推进分支引用。
- [x] **可观测性与控制台扩展**：
  - `crates/app/src/metrics.rs`：暴露完整 OpenMetrics `/metrics`（`neohub_cache_hit_bytes_total`、`neohub_upstream_fetch_bytes_total`、`neohub_active_transfers`、`neohub_storage_used_bytes`、`neohub_singleflight_coalesced_total` 等）。
  - `Dioxus` 控制台新增 **项目管理（Projects & Members）**、**访问令牌管理（Scoped Tokens）** 与 **安全审计日志（Audit Logs）** 页面。

#### 2. M3 验收门禁（DoD）
- [x] 使用官方 `huggingface_hub` Python `HfApi` 执行 `create_repo(private=True)` → `upload_folder()`（含普通 JSON/Markdown 与 LFS 大权重文件）→ `snapshot_download()` 往返全绿；
- [x] 上传一份与已缓存基础模型共享 90% 分片、仅新增 LoRA/部分微调层的新版本，断言已存在分片触发 LFS Batch 秒传（零重复字节上传）；
- [x] 越权测试：无权限 Token 读取/写入他人私有 Project 严格返回 `401/403` 并记录 `audit_events`。

---

### Milestone 4 (M4)：多源容灾、跨站点复制、离线 Bundle 与 NeoStor 生产集成

> 对齐设计文档：[02. 部署拓扑](02-architecture-and-tech-stack.md) · [04. 多源容灾](04-storage-and-hf-protocol.md) · [05. NeoStor 集成契约](05-neostor-integration-and-roadmap.md)

#### 1. 代码模块与文件清单
- [x] **`crates/sync/src/failover.rs`（多上游健康探测与分块级无感切换）**：
  - 按优先级管理多个上游源（如 `10: Peer NeoHub` → `20: ModelScope / 国内镜像` → `30: Hugging Face 官方`）；当高优源出现超时、`5xx` 或 `429` 时，自动切换至次优源继续按分块 Range 拉取，并通过 `SHA-256` 保证跨源拼接数据 100% 安全可信。
- [x] **`crates/sync/src/replication.rs`（跨机房 Push / Pull 增量复制）**：
  - 实现 `replicate_pull` 与 `replicate_push` 任务执行器：两个异地机房 `NeoHub` 实例先比对目标 Revision 的 `sha256` 清单差集，仅对缺失分片按 16 MiB 分块并发断点续传同步。
- [x] **`crates/sync/src/bundle.rs`（涉密/物理隔离网离线归档 CLI）**：
  - 实现 `neohub-server bundle export --repo <ns/repo> --rev <rev> -o model.nhbundle` 与 `neohub-server bundle import model.nhbundle`，内置 `manifest.json` 完整性清单校验，支持无外网机房摆渡盘导入。
- [x] **`crates/app/src/admin_api.rs`（`NeoStor` 平台集成 REST API）**：
  - 完整交付 `/api/v1/admin/sync-jobs`、`/api/v1/admin/repos/{ns}/{repo}/status`（含 `model_meta` 显存估算输出）、`/api/v1/admin/tokens`（短期实例级受限 Token 签发与吊销）、`/api/v1/admin/gc/run`。
- [x] **容器化与生产部署交付件**：
  - 多阶段瘦身 `Dockerfile`（产出静态/极简 `linux/amd64` 与 `linux/arm64` 镜像，不含编译工具链）；
  - `deploy/docker-compose/standalone-sqlite.yml`（单机边缘开箱即用模板）与 `deploy/docker-compose/ha-postgres-rustfs.yml`（IDC 生产高可用模板）；
  - `.github/workflows/release.yml`（Tag / 手动触发构建多架构镜像与静态二进制 Release 产物）。

#### 2. M4 与全项目收官验收门禁（DoD）
- [x] **跨站增量同步集成测试**：在单测/集成环境中启动 `Hub-A` 与 `Hub-B` 两个实例，验证 `Hub-B` 从 `Hub-A` 断点续传增量复制仓库且已存在公共分片零重复传输；
- [x] **离线 Bundle 往返测试**：`Hub-A` 导出 `.nhbundle` → 完全断网的 `Hub-B` 导入 → 下游客户端完整拉取全部文件并通过 `SHA-256` 校验；
- [x] **与 `NeoStor` 端到端联调**：`NeoStor` 调用 `/api/v1/admin/sync-jobs` 触发预热、读取 `recommended_vram_gb` 画像、签发实例受限 `HF_TOKEN`，机房 GPU 容器通过 `HF_ENDPOINT` 内网线速完成 `vLLM` / `SGLang` 模型冷启动。

---

### Milestone 5 (M5)：管理台体验迭代（对齐同类产品 MatrixHub 的最佳实践）

> 参照系：[MatrixHub](https://github.com/matrixhub-ai/matrixhub)（Go + React/Mantine 的同类自托管 HF 兼容仓库）。本里程碑只列未完成项。

#### 下一轮 UI 迭代（优先）

- [x] **「使用此模型」命令引导 Drawer**：模型详情页一键弹出按推理引擎（transformers / vLLM / SGLang）生成的可复制片段——`export HF_ENDPOINT=<本站>`、`hf download <ns/repo>`、`docker run vllm/vllm-openai --env HF_ENDPOINT=... --model <ns/repo>`、OpenAI 兼容推理测试请求。片段用纯函数拼装（endpoint / ns / repo 为参数），配 `#[cfg(test)]` 快照测试；入口放模型详情页 KPI 区（按钮「使用此模型 / Use this model」）。

#### 按节奏排期的 backlog（借鉴点，暂不承诺排期）

- [ ] **Git / Git LFS / SSH 协议访问仓库**（clone/pull/tag/push 模型仓库 + SSH key 管理）——缓议：需要 gitoxide 级协议实现与独立设计（pkt-line 协商 / packfile 生成 / LFS pointer 映射），HF 兼容 HTTP 数据面（resolve + LFS）已完整覆盖 `hf` CLI 与 vLLM/SGLang 客户端路径；启动前需先出设计文档。
- [x] **Robot accounts**（面向 CI/自动化的机器账号，与用户身份解耦）：`users.is_robot` 迁移（0002 双方言）+ `/api/v1/admin/robots` REST + 治理页管理板块；robot token 强制 `nh_r_` 前缀、禁止 admin scope、无法密码登录；
- [x] **终端用户自助 Profile 中心**（个人 access token 自助管理，弱化管理员依赖）：`/-/profile` 页 + `/api/ui/my/*` current-user 作用域 server fn（我的令牌 CRUD + 最近活动；SSH keys 随 Git 访问缓议）；
- [x] **同步任务执行历史视图**：任务行内详情面板（时间线/相对时长/进度 GiB/payload 参数/关联审计事件懒加载）；
- [x] **文件树目录导航**：仓库详情页目录式浏览（面包屑/子目录进入/rev 短 sha/搜索自动切平铺模式）。

---

## 三、新研发会话快速启动指引（Agent Handoff Guide）

当在独立会话（或 `/teamwork` / `/goal` 模式）中推进本仓库开发时，建议严格遵循以下工程纪律：

1. **按里程碑顺序增量提交**：严格按 `M0 → M1 → M2 → M3 → M4` 推进，每完成一个里程碑必须跑通该阶段的 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 及 **SQLite + PostgreSQL 双引擎测试**后再进入下一阶段。
2. **严守控制面与数据面物理分流**：任何大文件上传/下载路径（`resolve`、LFS `PUT/GET`、Bundle 流）必须直接挂载在原生 `Axum` 流式 Router 上使用 `Stream` / `AsyncRead`，**严禁**经过 `Dioxus #[server]` RPC 或将整个权重分片读入 `Vec<u8>` / `Bytes` 内存。
3. **完成即勾选更新本文档**：每交付并验证完一个子项，同步将本文档对应 `[ ]` 更新为 `[x]`，保持仓库开发状态单点可信。

---

**导航**：[← 上一篇：05. 与 NeoStor 算力/Token 工厂集成方案及研发路线图](05-neostor-integration-and-roadmap.md) · [返回文档目录](README.md) · [返回项目主页](../README.md)
