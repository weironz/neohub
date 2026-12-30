# 03. PostgreSQL + SQLite 双数据库兼容设计

> **文档摘要**：本文详述 `NeoHub` 如何在不牺牲各自原生引擎性能与高级特性的前提下，在 `crates/db` 层同时原生支持 **PostgreSQL** 与 **SQLite**。内容涵盖为何摒弃 `sqlx::Any` 而采用 `enum DbPool` 封装、SQLite WAL 读写分离连接池的高并发硬化方案、跨方言统一工程范式（UUIDv7、时间戳、JSON、无 Redis 原子队列抢占、双迁移树 CI 校验）以及全部 12 张核心表的完整 Schema 与索引定义。

---

## 一、为什么要原生支持 PostgreSQL + SQLite 双数据库？

作为一款定位“从单机 8 卡边缘服务器到百节点核心算力机房通用”的基础设施软件，单一数据库绑定会带来严重的场景割裂：

| 部署场景 | 仅支持 PostgreSQL 的痛点 | 仅支持 SQLite 的痛点 | NeoHub 双数据库原生方案收益 |
| :--- | :--- | :--- | :--- |
| **本地开发 / CI 自动化测试** | 必须拉起外部 PG 容器才能跑单测与联调 | — | 内存或临时文件 `sqlite::memory:` 毫秒级拉起全套集成测试 |
| **单机 8 卡一体机 / 边缘机房 / 涉密离线环境** | 仅为存几万条模型元数据就必须额外部署运维一套 PG 容器，增加崩溃恢复复杂度 | — | 单二进制内置 SQLite 零外部进程开箱即用，数据目录一键打包备份 |
| **核心 IDC 生产高可用集群** | — | 单文件不支持跨宿主机多副本并发写入（NFS 挂载 SQLite 存在严重文件锁损坏风险） | 无缝切换至机房共享高可用 **PostgreSQL**，支撑无状态多副本横向扩展与高并发分布式队列 |

---

## 二、`crates/db` 架构选型：为什么采用 `enum DbPool` 而非 `sqlx::Any`？

在使用 Rust `sqlx` 实现多数据库兼容时，很多项目第一反应是使用 `sqlx::AnyPool`。经过深入工程验证，**NeoHub 明确放弃 `sqlx::Any`，采用原生双驱动枚举 `enum DbPool` + 领域 Repository 方法封装**。

### 2.1 `sqlx::Any` 的四大工程缺陷

1. **严重的类型擦除摩擦**：`sqlx::Any` 仅暴露各数据库的最小公分母类型，原生 `uuid::Uuid`、`chrono::DateTime<Utc>`、`sqlx::types::Json<T>` 以及 `JSONB` 绑定在 `Any` 驱动下存在大量不支持或隐式退化报错。
2. **丢失连接池精细化控制能力**：SQLite 高并发场景必须配置专属的 `SqliteConnectOptions`（如 `journal_mode(Wal)`、`synchronous(Normal)`、读写池分离 `read_only(true)`），`AnyPool` 屏蔽了底层驱动专属钩子。
3. **事务隔离级别语法不兼容**：SQLite 在抢占任务锁时必须显式发起 `BEGIN IMMEDIATE` 以避免读事务升级写事务时触发瞬发 `SQLITE_BUSY_SNAPSHOT`，而标准 `pool.begin().await` 默认行为无法通过 `Any` 定制。
4. **方言专属高性能 SQL 受阻**：例如 PostgreSQL 的 `FOR UPDATE SKIP LOCKED`、`JSONB @>` GIN 索引查询与 `ON CONFLICT` 细节无法在单一 `Any` 查询字符串中优雅共存。

### 2.2 `enum DbPool` 原生双擎封装架构

我们在 `crates/db` 内部直接持有原生 `PgPool` 与读写分离的 `SqlitePools`，对外向 `crates/hf-api`、`crates/sync`、`crates/app` 暴露 **100% 数据库无关的领域 Repository 结构体**：

```rust
// crates/db/src/pool.rs
use sqlx::{PgPool, SqlitePool};

#[derive(Clone, Debug)]
pub struct SqlitePools {
    /// 多连接并发只读池（max_connections = 32, read_only = true）
    pub reader: SqlitePool,
    /// 单连接串行化写入池（max_connections = 1, 彻底根除写写锁竞争）
    pub writer: SqlitePool,
}

#[derive(Clone, Debug)]
pub enum DbPool {
    Postgres(PgPool),
    Sqlite(SqlitePools),
}

// 领域存储门面：上层业务完全不感知底层是 PG 还是 SQLite
#[derive(Clone)]
pub struct Database {
    pool: DbPool,
}

impl Database {
    pub fn repos(&self) -> RepoStore<'_> { RepoStore(&self.pool) }
    pub fn blobs(&self) -> BlobStore<'_> { BlobStore(&self.pool) }
    pub fn sync_jobs(&self) -> SyncJobStore<'_> { SyncJobStore(&self.pool) }
    pub fn auth(&self) -> AuthStore<'_> { AuthStore(&self.pool) }
    pub fn audit(&self) -> AuditStore<'_> { AuditStore(&self.pool) }
}
```

**设计优势**：
- 90% 的标准 CRUD 查询在 `RepoStore` 内部仅是极薄的 `match self.0` 分发，两边各自享受原生 `PgRow` / `SqliteRow` 的零损耗类型映射；
- 10% 的核心高并发逻辑（如分布式队列抢占、JSON 索引检索、分块状态批量 Upsert）可以针对 PG 和 SQLite 编写各自最极致的原生 SQL，互不妥协。

---

## 三、SQLite 高并发硬化方案（彻底消除 `SQLITE_BUSY`）

在 32 台 GPU 节点并发发起上千个分片 `HEAD/GET /resolve` 请求，同时后台回源协程高频更新 `blob_chunks` 分块进度时，未经调优的默认 SQLite 配置会瞬间抛出大量 `database is locked (SQLITE_BUSY)` 错误。NeoHub 通过以下三层硬化机制使单机 SQLite 轻松支撑数万 QPS 并发元数据访问：

### 3.1 连接级强制 `PRAGMA` 参数基线

每个新建 SQLite 连接在连接池 `after_connect` / `SqliteConnectOptions` 阶段强制执行以下指令：

```sql
PRAGMA journal_mode = WAL;          -- 开启预写日志：读不阻塞写，写不阻塞读
PRAGMA synchronous = NORMAL;        -- WAL 模式下保证 OS 崩溃一致性，大幅减少 fsync 次数
PRAGMA busy_timeout = 10000;        -- C 引擎底层等待锁超时设为 10 秒兜底
PRAGMA foreign_keys = ON;           -- 强制启用外键级联完整性约束
PRAGMA cache_size = -65536;         -- 每个连接分配 64 MiB 页缓存（负数代表 KiB）
PRAGMA temp_store = MEMORY;         -- 临时表与排序索引全走内存
PRAGMA mmap_size = 268435456;       -- 开启 256 MiB 内存映射读取，减少 read() 系统调用
PRAGMA wal_autocheckpoint = 2000;   -- 控制 WAL 文件周期性平滑 Checkpoint
```

### 3.2 物理读写连接池分离（Split Read / Serialized Write Pools）

这是在 Rust 异步高并发下跑稳 SQLite 的最核心设计：

1. **`reader` 只读连接池（默认 `max_connections = 32`，开启 `read_only(true)`）**：
   - 承接所有高频数据面只读路径（Token 鉴权查询、`/api/models` 元数据读取、`/resolve` 查找 `revision` 与 `blob_sha256`）。
   - 在 `WAL` 模式下，32 个读连接在多核 CPU 上**完全并行无锁执行**，即使此时 `writer` 正在写入新分块也零阻塞。
2. **`writer` 单连接写入池（严格固定 `max_connections = 1`）**：
   - SQLite 引擎在同一时刻物理上只允许一个写事务。若配置多个写连接，多个协程同时开启事务并在升级写锁时会触发无法靠 `busy_timeout` 恢复的 `SQLITE_BUSY_SNAPSHOT` 死锁回滚。
   - 将 `writer` 限制为 **单连接（`max_connections = 1`）** 后，所有写入请求在 `sqlx` 异步连接池的公平队列（Tokio Mutex Queue）中有序排队，配合单次微秒级 NVMe 写入与显式 `BEGIN IMMEDIATE`，实现**零锁冲突报错、每秒数千次平滑事务提交**。

### 3.3 高频访问指标的内存微批合并（Micro-Batched Access Telemetry）

每次 `GET /{ns}/{repo}/resolve/...` 下载命中时，都需更新 `blobs.last_accessed_at`（用于 LRU GC）和 `repositories.download_count`。**严禁在下载请求热路径上同步写库**：
- 数据面 Handler 仅通过无锁 `mpsc::try_send` 投递一条轻量访问事件；
- 后台 `STATW` 协程在内存中通过 `HashMap<Sha256, AccessDelta>` 聚合，**每 5 秒合并为单条批量事务**刷入数据库，将数千次并发随机写压缩为每 5 秒 1 次写入。

---

## 四、跨方言统一工程范式

### 4.1 全局主键：时间有序 `UUIDv7`

- 自增整数（`BIGSERIAL` / `INTEGER PRIMARY KEY AUTOINCREMENT`）在跨站点同步、离线包导入与分表合并时易产生冲突且暴露业务量级；随机 `UUIDv4` 则会导致 B-Tree 主键索引随机页分裂、写放大严重。
- NeoHub 所有实体主键（除 `blobs` 直接以 64 字符 `sha256` 为自然主键外）统一在 Rust 应用层通过 `uuid::Uuid::now_v7()` 生成 **RFC 9562 UUIDv7**（前 48 bit 为 Unix 毫秒时间戳，天然按创建时间递增）：
  - **PostgreSQL**：映射为原生 `UUID` 类型（16 字节二进制存储）；
  - **SQLite**：映射为规范化小写连字符 36 字符 `TEXT`（字典序与时间先后顺序 100% 等价，B-Tree 严格尾部追加）。

### 4.2 时间戳与 JSON 半结构化数据

| 数据类别 | Rust 领域类型 | PostgreSQL 存储与索引方案 | SQLite 存储与索引方案 |
| :--- | :--- | :--- | :--- |
| **UTC 时间戳** | `chrono::DateTime<Utc>` | `TIMESTAMPTZ NOT NULL DEFAULT NOW()` | 固定毫秒精度 RFC3339 UTC 字符串 `TEXT`（形如 `2026-12-30T21:58:04.123Z`，确保 `<=` / `ORDER BY` 字典序完全准确） |
| **模型元数据 / 配置扩展** | `sqlx::types::Json<ModelMeta>` | `JSONB NOT NULL DEFAULT '{}'::jsonb`，支持创建 `GIN` 索引加速标签与精度过滤 | `TEXT NOT NULL DEFAULT '{}'`（启用 SQLite 内置 JSON1 函数 `json_valid()` 校验约束及 `json_extract()` 表达式索引） |
| **布尔值** | `bool` | `BOOLEAN NOT NULL` | `INTEGER NOT NULL CHECK (col IN (0, 1))` |

### 4.3 零 Redis 分布式异步任务队列原子抢占（Atomic Job Claiming）

NeoHub 的模型预热、跨站点增量复制与离线包导入任务全部统一存储在 `sync_jobs` 表中。多 Worker 协程（在 PG 模式下包括多个无状态 `neohub` 容器副本）无需 Redis 即可实现严格不重不漏的原子抢占与崩溃超时接管：

**PostgreSQL 原生无锁抢占实现（`FOR UPDATE SKIP LOCKED`）**：
```sql
UPDATE sync_jobs
SET status = 'running',
    worker_id = $1,
    started_at = COALESCE(started_at, NOW()),
    heartbeat_at = NOW(),
    attempts = attempts + 1,
    updated_at = NOW()
WHERE id = (
    SELECT id
    FROM sync_jobs
    WHERE (
        (status = 'pending' AND next_run_at <= NOW())
        OR (status = 'running' AND heartbeat_at < NOW() - INTERVAL '60 seconds') -- 自动接管崩溃实例僵死任务
    )
    AND attempts < max_attempts
    ORDER BY priority DESC, created_at ASC
    FOR UPDATE SKIP LOCKED
    LIMIT 1
)
RETURNING *;
```

**SQLite 原生串行写池原子抢占实现（单连接 `writer` / `BEGIN IMMEDIATE`）**：
```sql
UPDATE sync_jobs
SET status = 'running',
    worker_id = ?1,
    started_at = COALESCE(started_at, ?2),
    heartbeat_at = ?2,
    attempts = attempts + 1,
    updated_at = ?2
WHERE id = (
    SELECT id
    FROM sync_jobs
    WHERE (
        (status = 'pending' AND next_run_at <= ?2)
        OR (status = 'running' AND heartbeat_at < ?3) -- ?3 = now - 60s RFC3339 UTC string
    )
    AND attempts < max_attempts
    ORDER BY priority DESC, created_at ASC
    LIMIT 1
)
RETURNING *;
```

### 4.4 双迁移树与 CI 契约一致性测试（Dual Migration Trees）

- 仓库维护两套编号与业务语义一一对齐的迁移目录：`migrations/postgres/NNNN_*.sql` 与 `migrations/sqlite/NNNN_*.sql`。
- 编译时通过 `sqlx::migrate!("../../migrations/postgres")` 与 `sqlx::migrate!("../../migrations/sqlite")` 同时静态嵌入单二进制，启动时根据 `--db-url` scheme（`postgres://` vs `sqlite://`）自动选择对应迁移器。
- **CI 强制双端契约门禁**：`crates/db/tests/contract_suite.rs` 中的每一个 Repository 测试用例均通过参数化宏**同时针对 SQLite 与 PostgreSQL 执行断言**，任何只改一边迁移或行为语义偏差的提交均无法通过 CI。

---

## 五、核心数据库实体关系与完整 Schema 设计

### 5.1 核心实体关系图（ER Diagram）

```mermaid
erDiagram
    USERS ||--o{ ACCESS_TOKENS : "owns"
    USERS ||--o{ PROJECT_MEMBERS : "joins"
    PROJECTS ||--o{ PROJECT_MEMBERS : "grants_rbac"
    PROJECTS ||--o{ REPOSITORIES : "namespaces"
    UPSTREAMS ||--o{ REPOSITORIES : "backs_cache"
    REPOSITORIES ||--o{ REVISIONS : "tracks_refs"
    REVISIONS ||--o{ TREE_ENTRIES : "snapshots"
    BLOBS ||--o{ TREE_ENTRIES : "deduplicates"
    BLOBS ||--o{ BLOB_CHUNKS : "tracks_16mib"
    REPOSITORIES ||--o{ SYNC_JOBS : "schedules"
    USERS ||--o{ AUDIT_EVENTS : "triggers"
```

---

### 5.2 全部 12 张核心表完整 Schema 与索引规范

以下 DDL 以 **PostgreSQL 生产标准语法** 给出完整字段、约束与索引定义，并在注释中标明 **SQLite 迁移脚本的精确类型映射规则**（`UUID` → `TEXT`, `TIMESTAMPTZ` → `TEXT`, `JSONB` → `TEXT`, `BOOLEAN` → `INTEGER`）。

#### 1. 用户与认证域：`users`、`access_tokens`

```sql
-- 1. 系统用户表
CREATE TABLE users (
    id              UUID PRIMARY KEY,                     -- SQLite: TEXT PRIMARY KEY (UUIDv7)
    username        TEXT NOT NULL UNIQUE,
    email           TEXT UNIQUE,
    password_hash   TEXT NOT NULL,                        -- Argon2id PHC 字符串
    is_sys_admin    BOOLEAN NOT NULL DEFAULT FALSE,       -- SQLite: INTEGER NOT NULL DEFAULT 0
    is_active       BOOLEAN NOT NULL DEFAULT TRUE,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),   -- SQLite: TEXT NOT NULL
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- 2. API 访问令牌表（支持用户个人 Token 与 NeoStor 签发的租户受限机器人 Token）
CREATE TABLE access_tokens (
    id              UUID PRIMARY KEY,
    user_id         UUID REFERENCES users(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    token_prefix    TEXT NOT NULL,                        -- 明文前缀如 "nh_p_8f2a" 供界面识别
    token_sha256    TEXT NOT NULL UNIQUE,                 -- 完整 Token 的 SHA-256 Hex（库内永不存明文）
    -- scopes JSON 示例: {"global": ["read"], "projects": {"tenant-a": ["read", "write"]}}
    scopes          JSONB NOT NULL DEFAULT '{}'::jsonb,   -- SQLite: TEXT CHECK (json_valid(scopes))
    expires_at      TIMESTAMPTZ,
    last_used_at    TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_access_tokens_user_id ON access_tokens(user_id);
```

#### 2. 多租户命名空间与 RBAC 域：`projects`、`project_members`

```sql
-- 3. 项目 / 组织命名空间表（对应 HF URL 中的 {namespace}，如 "deepseek-ai", "Qwen", "tenant-1024"）
CREATE TABLE projects (
    id                  UUID PRIMARY KEY,
    name                TEXT NOT NULL UNIQUE,             -- URL 路径段，大小写不敏感唯一索引约束
    display_name        TEXT NOT NULL,
    visibility          TEXT NOT NULL DEFAULT 'public'    -- 'public' | 'private'
                        CHECK (visibility IN ('public', 'private')),
    kind                TEXT NOT NULL DEFAULT 'proxy'     -- 'proxy' (缓存镜像命名空间) | 'hosted' (私有托管命名空间)
                        CHECK (kind IN ('proxy', 'hosted')),
    quota_limit_bytes   BIGINT,                           -- NULL 表示不限配额
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE UNIQUE INDEX idx_projects_name_lower ON projects (LOWER(name));

-- 4. 项目成员 RBAC 权限表
CREATE TABLE project_members (
    project_id      UUID NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    user_id         UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role            TEXT NOT NULL CHECK (role IN ('owner', 'maintainer', 'developer', 'guest')),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (project_id, user_id)
);
CREATE INDEX idx_project_members_user_id ON project_members(user_id);
```

#### 3. 上游源与模型仓库元数据域：`upstreams`、`repositories`、`revisions`、`tree_entries`

```sql
-- 5. 上游仓库源配置表（支持 Hugging Face / ModelScope / 上级或对等 NeoHub）
CREATE TABLE upstreams (
    id                  UUID PRIMARY KEY,
    name                TEXT NOT NULL UNIQUE,             -- 如 "hf-official", "modelscope-cn", "readyidc-hub"
    kind                TEXT NOT NULL CHECK (kind IN ('huggingface', 'modelscope', 'neohub')),
    endpoint_url        TEXT NOT NULL,                    -- 如 "https://huggingface.co"
    auth_token_enc      TEXT,                             -- AES-256-GCM 加密存储的上游 HF_TOKEN
    priority            INTEGER NOT NULL DEFAULT 100,     -- 数值越大越优先选用
    is_enabled          BOOLEAN NOT NULL DEFAULT TRUE,
    health_status       TEXT NOT NULL DEFAULT 'healthy' CHECK (health_status IN ('healthy', 'degraded', 'down')),
    concurrency_limit   INTEGER NOT NULL DEFAULT 16,      -- 单上游最大并发回源流保护
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- 6. 模型 / 数据集仓库主表
CREATE TABLE repositories (
    id                  UUID PRIMARY KEY,
    project_id          UUID NOT NULL REFERENCES projects(id) ON DELETE RESTRICT,
    name                TEXT NOT NULL,                    -- 如 "DeepSeek-R1", "Qwen3-235B-A22B-FP8"
    repo_type           TEXT NOT NULL DEFAULT 'model' CHECK (repo_type IN ('model', 'dataset')),
    sync_mode           TEXT NOT NULL DEFAULT 'proxy_cache'
                        CHECK (sync_mode IN ('proxy_cache', 'hosted', 'mirror')),
    upstream_id         UUID REFERENCES upstreams(id) ON DELETE SET NULL,
    upstream_repo_path  TEXT,                             -- 允许映射不同名的上游路径，默认 "{ns}/{name}"
    default_branch      TEXT NOT NULL DEFAULT 'main',
    description         TEXT,
    -- 纯 Rust Safetensors / GGUF 探针自动解析写入的硬件与架构元数据:
    -- {"architecture":"DeepseekV3ForCausalLM","parameters":671000000000,"dtypes":{"F8_E4M3":685000000000},"estimated_vram_gb":790}
    model_meta          JSONB NOT NULL DEFAULT '{}'::jsonb,
    total_size_bytes    BIGINT NOT NULL DEFAULT 0,
    download_count      BIGINT NOT NULL DEFAULT 0,
    is_pinned           BOOLEAN NOT NULL DEFAULT FALSE,   -- 置为 TRUE 时下属活跃 Revision 的 Blob 豁免 LRU GC
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (project_id, repo_type, name)
);
CREATE UNIQUE INDEX idx_repos_lookup ON repositories (project_id, repo_type, LOWER(name));
-- PostgreSQL 专属 GIN 索引（仅存在于 migrations/postgres/）:
-- CREATE INDEX idx_repos_model_meta_gin ON repositories USING GIN (model_meta);

-- 7. 版本引用与提交快照表（映射分支名/Tag 到 40 位不可变 Commit OID）
CREATE TABLE revisions (
    id                  UUID PRIMARY KEY,
    repository_id       UUID NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    ref_name            TEXT NOT NULL,                    -- 分支/Tag 名（如 "main", "v1.0"）或直接是 40 位 commit sha
    commit_oid          TEXT NOT NULL,                    -- 40 位十六进制 Commit SHA（响应 X-Repo-Commit 必需）
    parent_commit_oid   TEXT,
    commit_message      TEXT,
    author_name         TEXT,
    is_complete         BOOLEAN NOT NULL DEFAULT FALSE,   -- 该版本下所有 tree_entries 的 Blob 是否已 100% 本地就绪
    upstream_synced_at  TIMESTAMPTZ,                      -- 缓存 TTL 刷新校验时间戳
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (repository_id, ref_name)
);
CREATE INDEX idx_revisions_repo_commit ON revisions (repository_id, commit_oid);

-- 8. 版本文件树条目表（将逻辑文件路径映射到全局去重的 CAS Blob SHA-256）
CREATE TABLE tree_entries (
    id                  UUID PRIMARY KEY,
    revision_id         UUID NOT NULL REFERENCES revisions(id) ON DELETE CASCADE,
    file_path           TEXT NOT NULL,                    -- 如 "config.json", "model-00001-of-00163.safetensors"
    size_bytes          BIGINT NOT NULL,
    blob_sha256         TEXT NOT NULL REFERENCES blobs(sha256) ON DELETE RESTRICT,
    is_lfs              BOOLEAN NOT NULL DEFAULT FALSE,
    upstream_etag       TEXT,                             -- 记录上游原始 ETag / X-Linked-Etag
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (revision_id, file_path)
);
CREATE INDEX idx_tree_entries_blob ON tree_entries (blob_sha256);
```

#### 4. CAS 内容寻址与分块断点续传域：`blobs`、`blob_chunks`

```sql
-- 9. 全局 CAS 物理对象主表（以 64 位小写 Hex SHA-256 为自然主键）
CREATE TABLE blobs (
    sha256              TEXT PRIMARY KEY CHECK (LENGTH(sha256) = 64),
    size_bytes          BIGINT NOT NULL CHECK (size_bytes >= 0),
    storage_state       TEXT NOT NULL DEFAULT 'downloading'
                        CHECK (storage_state IN ('downloading', 'ready', 'failed', 'evicted')),
    chunk_size_bytes    INTEGER NOT NULL DEFAULT 16777216, -- 默认 16 MiB (16 * 1024 * 1024)
    total_chunks        INTEGER NOT NULL DEFAULT 1,
    completed_chunks    INTEGER NOT NULL DEFAULT 0,
    ref_count           BIGINT NOT NULL DEFAULT 0,         -- 被 tree_entries 引用的计数
    pin_count           BIGINT NOT NULL DEFAULT 0,         -- 被 Pinned 仓库锁定的引用计数（>0 禁止 GC 驱逐）
    content_media_type  TEXT,                              -- 如 "application/octet-stream", "application/json"
    owner_instance_id   TEXT,                              -- 多副本部署下当前负责回源写入的实例标识
    lease_expires_at    TIMESTAMPTZ,
    last_accessed_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
-- 高低水位线 LRU GC 扫描专用复合索引：仅扫描 ready 且未被 Pin 的最冷缓存对象
CREATE INDEX idx_blobs_lru_gc ON blobs (last_accessed_at ASC)
    WHERE storage_state = 'ready' AND pin_count = 0;

-- 10. 大文件 16 MiB 分块持久化状态表（支撑超大权重断网/进程重启后的秒级断点续传）
CREATE TABLE blob_chunks (
    blob_sha256         TEXT NOT NULL REFERENCES blobs(sha256) ON DELETE CASCADE,
    chunk_index         INTEGER NOT NULL CHECK (chunk_index >= 0),
    offset_bytes        BIGINT NOT NULL,
    length_bytes        INTEGER NOT NULL,
    blake3_hex          TEXT,                              -- 分块落盘后的 BLAKE3 快速完整性摘要
    completed_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (blob_sha256, chunk_index)
);
```

> [!NOTE]
> 当某个 `blob` 的所有分块下载完毕并通过整包 `SHA-256` 最终校验晋升为 `storage_state = 'ready'` 后，引擎会自动清理该 `blob_sha256` 在 `blob_chunks` 中的临时分块记录，保持 `blob_chunks` 表始终极致轻量（仅存放当前未完成或中断的大文件分块状态）。

#### 5. 异步同步任务与安全审计域：`sync_jobs`、`audit_events`

```sql
-- 11. 无 Redis 持久化异步任务队列表
CREATE TABLE sync_jobs (
    id                  UUID PRIMARY KEY,
    job_type            TEXT NOT NULL
                        CHECK (job_type IN ('prewarm', 'replicate_pull', 'replicate_push', 'bundle_import', 'gc')),
    repository_id       UUID REFERENCES repositories(id) ON DELETE CASCADE,
    target_revision     TEXT,                             -- 如 "main" 或指定 Commit SHA
    -- payload JSON 示例: {"allow_patterns":["*.safetensors","*.json"],"ignore_patterns":["*.bin"],"pin":true,"source_upstream_id":"..."}
    payload             JSONB NOT NULL DEFAULT '{}'::jsonb,
    status              TEXT NOT NULL DEFAULT 'pending'
                        CHECK (status IN ('pending', 'running', 'succeeded', 'failed', 'cancelled')),
    priority            INTEGER NOT NULL DEFAULT 0,       -- 生产紧急扩容预热可设高优先级插队
    progress_bytes      BIGINT NOT NULL DEFAULT 0,
    total_bytes         BIGINT NOT NULL DEFAULT 0,
    worker_id           TEXT,
    attempts            INTEGER NOT NULL DEFAULT 0,
    max_attempts        INTEGER NOT NULL DEFAULT 5,
    next_run_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    started_at          TIMESTAMPTZ,
    heartbeat_at        TIMESTAMPTZ,
    finished_at         TIMESTAMPTZ,
    last_error          TEXT,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_sync_jobs_claim ON sync_jobs (status, next_run_at, priority DESC, created_at ASC);
CREATE INDEX idx_sync_jobs_repo ON sync_jobs (repository_id, created_at DESC);

-- 12. 企业级操作与数据访问审计表
CREATE TABLE audit_events (
    id                  UUID PRIMARY KEY,
    actor_user_id       UUID REFERENCES users(id) ON DELETE SET NULL,
    actor_token_prefix  TEXT,
    client_ip           TEXT,
    action              TEXT NOT NULL,                    -- 'repo.pull' | 'repo.push' | 'sync.trigger' | 'token.create' | 'rbac.update'
    project_name        TEXT,
    repo_name           TEXT,
    revision_ref        TEXT,
    bytes_transferred   BIGINT NOT NULL DEFAULT 0,
    cache_hit_mode      TEXT,                             -- 'hit' | 'stream_through' | 'miss' | NULL
    status_code         INTEGER NOT NULL,
    duration_ms         BIGINT NOT NULL DEFAULT 0,
    detail              JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_audit_events_created_at ON audit_events (created_at DESC);
CREATE INDEX idx_audit_events_repo ON audit_events (project_name, repo_name, created_at DESC);
```

---

**导航**：[← 上一篇：02. 系统总体架构与技术栈](02-architecture-and-tech-stack.md) · [文档目录](README.md) · [下一篇：04. CAS 存储引擎、Singleflight 流式缓存与 HF 协议规范 →](04-storage-and-hf-protocol.md)
