# 04. CAS 存储引擎、Singleflight 流式穿透缓存与 HF 协议规范

> **文档摘要**：本文深入 `NeoHub` 重 I/O 数据面的核心设计，详细定义基于 `OpenDAL` 的两级扇出 CAS 内容寻址存储布局、高低水位线 LRU 垃圾回收器、**Singleflight + 16 MiB 分块位图（Chunk Bitmap）边拉边发流式穿透引擎**、零 Python 纯 Rust `safetensors`/`GGUF` 元数据在线探针，以及完整兼容 `vLLM`/`SGLang`/`huggingface_hub`（含 2025–2026 HF Xet / CAS-Bridge 重定向架构）的 HTTP 协议规范。

---

## 一、CAS 内容寻址存储引擎与生命周期管理

### 1.1 两级扇出存储目录布局（2-Level Fan-Out CAS Layout）

大模型生态中存在大量跨版本、跨衍生仓库的文件级重复（例如：同一仓库打新 Tag 仅修改了 `tokenizer_config.json`，其余 163 个 `.safetensors` 权重分片分毫不差；或 Base 模型与微调合并仓库共享底座文件）。NeoHub 彻底抛弃按“仓库路径”重复存放大文件的传统做法，采用全局统一的 **`SHA-256` 内容寻址存储（Content-Addressable Storage, CAS）**：

```text
<storage_root>/
├── blobs/
│   └── sha256/
│       └── {ab}/                                   # sha256[0..2] 一级目录 (256 桶)
│           └── {cd}/                               # sha256[2..4] 二级目录 (65,536 桶)
│               └── {abcdef0123...64_hex_sha256}    # 不可变最终物理对象 (只读)
├── staging/
│   ├── inflight/
│   │   └── {sha256}.part                           # 正在回源拉取的预分配流式缓存文件
│   └── uploads/
│       └── {upload_uuid}.part                      # 客户端 Git LFS PUT 临时上传文件
└── bundles/
    └── {job_uuid}.tar.zst                          # 离线导入导出归档工作区
```

- **规避单目录百万 Inode 退化**：通过 `{ab}/{cd}` 两级十六进制前缀扇出（共 $256 \times 256 = 65536$ 个子目录），无论是本地 `XFS` / `ext4` NVMe 文件系统还是 `NFS`，目录项查找始终保持 $O(1)$ 常数级延迟；在 `OpenDAL` S3 后端（`RustFS` / `MinIO`）上同样天然分散对象前缀热点。

### 1.2 Staging 预写、SHA-256 强校验与原子提交（Atomic Promotion）

任何未完成全量哈希校验的数据**绝不允许**直接出现在 `blobs/sha256/` 正式路径下：

1. **预分配与写入**：新触发的回源流或客户端 LFS 上传首先在 `staging/inflight/{sha256}.part` 创建文件（本地 NVMe 下调用 `fallocate` 预留连续磁盘块，消除多流并发写入时的磁盘碎片）。
2. **校验晋升**：
   - **单流顺序写入**：边写盘边通过硬件加速 `sha2::Sha256` 状态机增量更新摘要；
   - **多线程并发分块 / 断点续传写入**：每个 16 MiB 分块写入时即时计算 `BLAKE3` 记入 `blob_chunks`，全部分块收齐后执行一次高速顺序校验确认整包 `SHA-256` 与期望 OID 100% 吻合（同时校验物理字节数等于 `expected_size`）。
3. **原子可见性切换**：
   - **本地 FS / NFS**：执行 POSIX 原子 `rename(staging_path, final_cas_path)`，随后更新数据库 `blobs.storage_state = 'ready'` 并清理 `blob_chunks`；
   - **S3 对象存储后端**：在配置了 `local_cache_dir` 时，先在本地 NVMe Staging 盘完成高速边拉边发与校验，随即异步通过 S3 Multipart Upload 持久化至 `RustFS / MinIO` 的 `blobs/sha256/{ab}/{cd}/{sha256}` 对象键。

### 1.3 引用计数、Pin 豁免保护与高低水位线 LRU GC

- **逻辑删除与引用计数（`ref_count`）**：删除某个历史 Revision 或模型仓库时，事务内递减关联 `blobs.ref_count`。只要 `ref_count > 0`，其他共享该分片的仓库不受任何影响。
- **核心生产模型锁定（`pin_count`）**：当仓库开启 `is_pinned = true`（如平台在线 Token 工厂主力模型 `DeepSeek-R1`），其默认分支或指定生产 Revision 下所有 Blob 的 `pin_count > 0`，**永久豁免缓存驱逐**。
- **双水位线磁滞回收（Hysteresis Watermark LRU GC）**：
  - 后台 `GC Worker` 周期监测存储池已用空间占比（或配置的 `max_capacity_bytes`）；
  - 当使用率突破 **高水位线（默认 `85%`）** 时触发回收循环：利用 `idx_blobs_lru_gc` 索引按 `last_accessed_at ASC` 挑选 `storage_state = 'ready'`、`pin_count = 0` 且当前内存中无活跃读取流（`active_readers == 0`）的冷缓存 Blob；
  - 驱逐 `proxy_cache` 模式的物理文件后，将 `blobs.storage_state` 标记为 `'evicted'`（**保留 `revisions` 与 `tree_entries` 元数据记录**，下次若有节点再次请求该冷模型，自动无缝重新触发透明回源），直至磁盘占用回落到 **低水位线（默认 `70%`）** 停止，避免临界点频繁抖动。

---

## 二、Singleflight + 16 MiB Chunk Bitmap 流式穿透缓存引擎

这是 NeoHub 应对 **“百节点并发冷启动风暴”** 最核心的架构设计。

### 2.1 核心目标

当机房本地缓存尚未命中某 4.3 GB 的 `.safetensors` 分片，而 32 台 GPU 节点在同一秒内并发发起 `GET /{ns}/{repo}/resolve/{rev}/model-00001-of-00163.safetensors` 时，引擎必须同时满足以下三点：

1. **上游零重复流量**：对上游（Hugging Face / ModelScope）仅建立 **1 个** 受控多连接分块回源任务（Singleflight Coalescing）；
2. **下游零整包等待（Stream-Through 边拉边发）**：32 台 GPU 节点无需等待整个 4.3 GB 下载完成，只要第 `0` 号 16 MiB 分块落入本地 NVMe `staging` 文件，全部 32 台节点立刻从本地 NVMe 并发流式读取第 `0` 块，紧跟写入前沿推进；
3. **崩溃可断点续传**：若拉取到 3.8 GB 时上游断网或服务重启，恢复后直接从已落盘的 16 MiB 分块位图处发起 HTTP `Range` 续传。

### 2.2 核心内存状态机结构

```rust
// crates/storage/src/singleflight.rs (核心数据结构设计)
pub const DEFAULT_CHUNK_SIZE: u64 = 16 * 1024 * 1024; // 16 MiB

pub struct InflightRegistry {
    transfers: DashMap<Sha256Hash, Arc<InflightTransfer>>,
}

pub struct InflightTransfer {
    pub sha256: Sha256Hash,
    pub total_size: u64,
    pub chunk_size: u64,
    pub staging_path: PathBuf,
    /// 位图快照广播通道：每当任意 16 MiB 分块落盘 pwrite 完成，立即发布最新位图唤醒所有下游读者
    pub bitmap_tx: tokio::sync::watch::Sender<Arc<BitVec>>,
    pub bitmap_rx: tokio::sync::watch::Receiver<Arc<BitVec>>,
    /// 当前正在读取该 staging/final 文件的下游连接计数（防止 GC 或异常清理误删）
    pub active_readers: AtomicUsize,
    /// 终态通知：Ready(final_path) 或 Failed(Arc<StorageError>)
    pub terminal_state: RwLock<Option<Result<PathBuf, Arc<StorageError>>>>,
}
```

### 2.3 并发冷启动边拉边发完整交互时序

```mermaid
sequenceDiagram
    autonumber
    participant N1 as GPU Node 1 - vLLM
    participant N32 as GPU Nodes 2..32 - vLLM
    participant API as NeoHub Resolve Handler
    participant SF as InflightRegistry - 16MiB Bitmap
    participant NVME as Local NVMe Staging Disk
    participant UP as Upstream - HF Xet / ModelScope

    N1->>API: GET /resolve/main/model-00001.safetensors
    API->>SF: get_or_spawn_transfer(sha256, size=4.3GB)
    Note over SF: 首次 Miss: 创建 InflightTransfer & 275-bit 位图
    SF->>NVME: fallocate staging/inflight/{sha256}.part
    SF->>UP: 异步启动受控并发 Range 回源 (Chunk 0, 1, 2, 3...)

    N32->>API: 31 台节点几乎同时发起同一 GET 请求
    API->>SF: get_or_spawn_transfer(sha256)
    Note over SF: Singleflight 命中活跃传输! 零额外回源请求

    UP-->>SF: 返回 Chunk 0 (bytes 0..16777215) 数据流
    SF->>NVME: pwrite_all(offset=0, 16MiB) & 记录 blob_chunks
    SF-->>SF: 置位 bitmap[0]=true 并通过 watch::Sender 广播

    par 32 台 GPU 节点由本地 NVMe 并发线速流式推送 Chunk 0
        SF-->>N1: pread(offset=0..16MiB) 流式写出
        SF-->>N32: pread(offset=0..16MiB) 并发流式写出
    end

    loop Chunk 1 .. Chunk N-1 流水线持续推进
        UP-->>SF: 返回 Chunk k (16MiB)
        SF->>NVME: pwrite_all(offset=k*16MiB)
        SF-->>SF: bitmap[k]=true & watch 唤醒跟读游标
        SF-->>N1: 零等待紧随流式写出 Chunk k
        SF-->>N32: 零等待紧随流式写出 Chunk k
    end

    Note over SF,NVME: 全部分块完成 -> 校验整包 SHA-256 -> 原子 rename 至 blobs/sha256/ab/cd/...
    SF-->>N1: 最后一个分块发送完毕 (200 OK 流正常闭合)
    SF-->>N32: 最后一个分块发送完毕 (200 OK 流正常闭合)
```

### 2.4 随机跳跃 `Range` 请求的智能处理策略

客户端（如 `safetensors` 远程懒加载或 `hf_transfer` 多线程切片）有时不会从 `offset = 0` 顺序请求，而是直接请求文件中间或末尾的某个区间 `Range: bytes=start-end`：

1. **已落盘分块（Fast Path）**：若请求区间覆盖的 `[start_chunk ..= end_chunk]` 在 `BitVec` 中已全部为 `true`，直接从 `staging` 文件 `pread` 零等待返回 `206 Partial Content`。
2. **邻近前沿等待（Coalesced Wait）**：若 `start_chunk` 距离当前回源游标在合理窗口内（如前方 `<= 4` 个 Chunk，即 64 MiB 内），订阅 `bitmap_rx.changed().await` 等待几百毫秒即刻无缝流式返回。
3. **远端微探测直通或优先抢占（Out-of-Order Priority / Bypass）**：
   - 若请求为**小探测请求**（如 `< 2 MiB`，典型如解析器探测文件头尾索引），且当前顺序回源尚在文件开头，直接向上游发起一次轻量独立 `Range` 旁路请求并缓存，毫秒级响应客户端，绝不阻塞在数百 MB 前序数据之后；
   - 若请求为 `hf_transfer` 发起的**大块远端分片**（如 `bytes=2147483648-2254857830`），回源调度器的工作队列自动将该区间对应的 16 MiB Chunk 提升为最高拉取优先级（Priority Work-Stealing），按需调度上游分块 Worker 优先填充。

---

## 三、零 Python 纯 Rust 模型元数据流式解析器

NeoHub 在 `crates/storage/src/inspector.rs` 中内置了零外部依赖、内存安全的纯 Rust 模型格式探针，在文件首次写入或同步完成的瞬间自动生成精确硬件画像并存入 `repositories.model_meta`。

### 3.1 `safetensors` 零拷贝头部解析

`safetensors` 二进制格式极其优雅：
```text
+------------------------+-----------------------------------------+-------------------------------+
| 8 Bytes (u64 LE: N)    | N Bytes (UTF-8 JSON Header)             | Raw Tensor Buffers (数 GB)    |
+------------------------+-----------------------------------------+-------------------------------+
```

- **解析流程**：NeoHub 仅需读取文件起始 8 字节获得 `header_len = N`（安全上限校验 `N <= 100 MiB` 防止畸形包 OOM），再读取紧随其后的 `N` 字节 JSON（通常仅 **20 KB ~ 400 KB**），**完全无需触碰后面数 GB 的权重张量字节**！
- **多文件分片聚合**：
  - 若仓库包含 `model.safetensors.index.json`（记录 `weight_map` 及 `metadata.total_size`）与 `config.json`（记录 `architectures`、`hidden_size`、`num_hidden_layers`、`quantization_config`），优先结合每个分片的 `safetensors` Header 精确累加每个张量的参数个数 $\prod_{d \in \text{shape}} d$ 与各精度字节占比。

### 3.2 `GGUF` 流式二进制头部解析

针对边缘/本地推理常用的 `llama.cpp` / `Ollama` `GGUF` 单文件模型：
- 读取前 4 字节校验 Magic `GGUF`（`0x47, 0x47, 0x55, 0x46`）、`version`（v2 / v3）、`tensor_count (u64)` 与 `metadata_kv_count (u64)`；
- 流式扫描头部 KV 区，提取 `general.architecture`、`general.name`、`general.size_label`、`general.file_type`（如 `Q4_K_M`、`Q8_0`）与 `*.context_length`，遇到数据张量对齐区前即刻停止读取。

### 3.3 推理显存（VRAM）自动估算模型

基于精确统计出的全仓权重总字节数 $W_{\text{bytes}}$（及参数量 $P$），NeoHub 自动输出分级显存参考值供前端控制台与 `NeoStor` 调度器使用：

$$\text{VRAM}_{\text{weights\_gb}} = \frac{W_{\text{bytes}}}{1024^3}, \qquad \text{VRAM}_{\text{recommended\_gb}} = \lceil \text{VRAM}_{\text{weights\_gb}} \times 1.20 + 2.0 \rceil$$

*(其中 $20\%$ 余量与 $2.0\text{ GiB}$ 基线用于覆盖默认上下文 KV Cache 池、CUDA Context 及推理引擎通信缓冲区开销。)*

自动写入数据库的 `model_meta` JSON 示例：
```json
{
  "format": "safetensors",
  "shard_count": 163,
  "architecture": "DeepseekV3ForCausalLM",
  "total_parameters": 671026415616,
  "parameter_label": "671B",
  "dominant_dtype": "F8_E4M3",
  "dtype_bytes": {
    "F8_E4M3": 642815200256,
    "BF16": 42310483968
  },
  "weight_size_gb": 638.07,
  "recommended_vram_gb": 768,
  "recommended_gpu_spec": "8x H200-141G or 2x 8xH100-80G"
}
```

---

## 四、Hugging Face Hub 协议完整兼容规范

NeoHub 严格对照官方 Python `huggingface_hub`（`v0.26+` ~ `v1.x`）、Rust `hf-hub`、`hf_transfer` 以及 `vLLM` / `SGLang` 加载器的源码契约实现协议栈。

### 4.1 元数据与身份鉴权 API

| HTTP 方法与端点 | 用途说明 | 关键请求参数 / Header | 核心响应契约 |
| :--- | :--- | :--- | :--- |
| `GET /api/whoami-v2` | 客户端校验 `HF_TOKEN` 身份与权限 | `Authorization: Bearer nh_...` | 返回用户名、邮箱、`orgs`（映射用户有权限的 `projects` 列表及读写角色） |
| `GET /api/models/{ns}/{repo}` | 获取模型默认分支仓库详情 (`model_info`) | 可选 `?blobs=true` | 返回 `id`、`sha`（40位 `commit_oid`）、`private`、`siblings`（文件列表及 LFS `size`/`oid`）、`safetensors` 参数统计 |
| `GET /api/models/{ns}/{repo}/revision/{rev}` | 获取特定分支/Tag/Commit 的快照详情 | `{rev}` 可为 `main`、Tag 或 40位 SHA | 与上同，严格锁定返回对应 Revision 的 `sha` 与 `siblings` 快照 |
| `GET /api/models/{ns}/{repo}/tree/{rev}` | 浏览目录树（支持子目录 `/{*path}`） | `?recursive=true&expand=true` | JSON 数组，每项含 `type` (`file`/`directory`)、`path`、`size`、`oid`、`lfs: {oid, size, pointerSize}` |
| `GET /api/datasets/{ns}/{repo}...` | 数据集协议同构端点 | 与 `models` 完全对称 | 在内部自动路由至 `repo_type = 'dataset'` 查询 |

### 4.2 下载热路径 API（`HEAD` / `GET` Resolve）

**端点路径**：
- 模型：`HEAD | GET /{namespace}/{repo}/resolve/{rev}/{*path}`
- 数据集：`HEAD | GET /datasets/{namespace}/{repo}/resolve/{rev}/{*path}`

#### 关键响应 Header 铁律（缺一不可！）

`huggingface_hub` 客户端在构建本地 `~/.cache/huggingface/hub/models--{ns}--{repo}/snapshots/{commit_sha}/` 符号链接缓存结构时，**强依赖 `HEAD` 或 `GET` 响应中的以下专属 HTTP 头**：

```http
HTTP/1.1 200 OK
Content-Type: application/octet-stream
Content-Length: 4368921408
Accept-Ranges: bytes
ETag: "a3f5c8e91b2d4f60718293a4b5c6d7e8f90123456789abcdef0123456789abcd"
X-Repo-Commit: 7f8e9d0c1b2a3f4e5d6c7b8a9f0e1d2c3b4a5f6e
X-Linked-Etag: "a3f5c8e91b2d4f60718293a4b5c6d7e8f90123456789abcdef0123456789abcd"
X-Linked-Size: 4368921408
X-NeoHub-Cache: HIT
```

> [!WARNING]
> **协议陷阱提示**：
> 1. `ETag` 与 `X-Linked-Etag` 的值**必须包含首尾英文双引号 `"..."`**（符合 RFC 9110 ETag 强校验器语法），否则部分版本的 `huggingface_hub` 正则剥离校验会异常。
> 2. `X-Repo-Commit` **必须是完整的 40 位小写十六进制 Commit SHA**（绝不能直接把分支名 `"main"` 原样填回），否则客户端本地快照目录名与离线校验将失效。

#### RFC 9110 `Range` 分片下载精确支持

为了完美跑满 `hf_transfer` 的多并发切片下载与推理引擎断点续传：
- 请求携带 `Range: bytes=0-16777215` → 返回状态码 **`206 Partial Content`**，并附带：
  - `Content-Range: bytes 0-16777215/4368921408`
  - `Content-Length: 16777216`
- 请求携带后缀或开放区间（如 `Range: bytes=1048576-` 或 `Range: bytes=-65536`）→ 严格按 RFC 9110 计算真实字节边界；
- 请求起始偏移超出文件大小（`start >= total_size`）→ 返回 **`416 Range Not Satisfiable`** 及 `Content-Range: bytes */4368921408`。

#### 双数据出向模式：Stream-Through 直出 vs. S3 `307` 预签名卸载

1. **默认模式（Stream-Through 直出）**：NeoHub 直接返回 `200 OK` 或 `206 Partial Content` 字节流。优势在于**支持冷缓存边拉边发**，且客户端只需能够访问 NeoHub 单一 IP:Port，网络防火墙策略最简单。
2. **可选卸载模式（`enable_s3_presigned_redirect = true`）**：当底层后端为机房同内网高速 `RustFS / MinIO` 且目标 Blob 已经处于 `storage_state = 'ready'` 时，NeoHub 在 `HEAD/GET` 响应中携带 `X-Repo-Commit`、`X-Linked-Etag`、`X-Linked-Size`，同时返回 **`307 Temporary Redirect`**，`Location` 指向内网 `RustFS` 的短效（如 15 分钟）Presigned GET URL。`huggingface_hub` 原生支持先提取第一跳的 `X-Repo-*` 头再跟随 `307` 直连对象存储高速拉取，使单台小型 NeoHub 实例也能调度百台对象存储节点的聚合带宽。

---

### 4.3 私有模型上传协议（Git LFS Batch API + Commit NDJSON）

租户在训练/微调完私有模型后，无需配置 SSH Key 或复杂的 Git 裸仓库，直接使用官方 `hf upload` / `HfApi().upload_folder()` 即可推送至 NeoHub 的 `hosted` 命名空间：

#### 第一步：大文件预上传协商（`POST /api/{repo_type}s/{ns}/{repo}/preupload/{rev}` 与 Git LFS Batch）
- **端点 1**：`POST /api/models/{ns}/{repo}/preupload/{rev}`  
  接收待上传文件样本列表，判断哪些文件按普通小文本内联提交（`< 10 MiB` 配置文件/Markdown），哪些文件走 LFS（`uploadMode: "lfs"`，如 `.safetensors`、`.gguf`、`.bin`）。
- **端点 2**：`POST /{ns}/{repo}.git/info/lfs/objects/batch`  
  接收客户端计算的待上传文件 `{ "oid": "<sha256>", "size": 4368921408 }` 数组：
  - **全局 CAS 秒传去重**：若 `blobs` 表中该 `sha256` 已处于 `ready` 状态（例如底座未修改的层已在库中），返回对象中**省略 `actions` 字段**，客户端直接跳过数 GB 网络传输实现瞬时秒传！
  - **未命中签发上传地址**：返回 `actions.upload.href = "http://neohub.../api/lfs/objects/{oid}"` 与 `actions.verify.href`。

#### 第二步：大文件流式上传与校验（`PUT /api/lfs/objects/{oid}`）
- 流式接收请求 Body 写入 `staging/uploads/{uuid}.part`，边收边算 `SHA-256`；
- 校验 `computed_sha256 == {oid}` 且字节数匹配后，原子晋升至 `blobs/sha256/{ab}/{cd}/{oid}` 并标记 `ready`（初始 `ref_count = 0`，等待第三步 Commit 绑定）。

#### 第三步：原子版本提交（`POST /api/models/{ns}/{repo}/commit/{rev}`）
- 解析 `Content-Type: application/x-ndjson`（Newline-Delimited JSON）多行流：
  - `{"key": "header", "value": {"summary": "Upload fine-tuned checkpoint"}}`
  - `{"key": "lfsFile", "value": {"path": "model-00001.safetensors", "algo": "sha256", "oid": "...", "size": 4368921408}}`
  - `{"key": "file", "value": {"path": "config.json", "content": "...", "encoding": "base64"}}`（小文件即时计算 `SHA-256` 存入 CAS）
  - `{"key": "deletedFile", "value": {"path": "old.bin"}}`
- 在单个数据库写事务内：基于父 Revision 的 `tree_entries` 叠加本次增量变更，生成确定性 40 位新 `commit_oid`，更新分支 `revisions` 指针，批量递增新增 `blobs.ref_count`，并异步触发 `safetensors`/`GGUF` 元数据探针刷新 `repositories.model_meta`。

---

### 4.4 Hugging Face Xet / CAS-Bridge 上游代理机制与多源容灾

#### 1. 深度适配 2025–2026 HF Xet / CAS-Bridge 重定向链路

当 NeoHub 作为缓存代理向上游 `https://huggingface.co/{ns}/{repo}/resolve/{rev}/{path}` 发起冷缓存回源时，现代 Hugging Face 服务端的响应路径如下：

```mermaid
flowchart LR
    NH["NeoHub Upstream Client"] -->|"1. GET huggingface.co/.../resolve/... (携带 Bearer hf_xxx)"| HF["huggingface.co 边缘层"]
    HF -->|"2. 302/307 Redirect (响应头含 X-Repo-Commit & X-Linked-Etag)"| NH
    NH -->|"3. 拦截提取元数据 & 跨域自动剥离 Authorization 头"| XET["cas-bridge.xethub.hf.co / CloudFront 签名 URL"]
    XET -->|"4. 200 / 206 高速字节流"| NH
```

NeoHub 上游客户端（`crates/hf-api/src/upstream.rs`）实施了三项关键工程保障：
1. **禁止自动黑盒跟随第一跳**：使用非自动跳转或自定义 `reqwest::redirect::Policy` 显式检查第一跳 `302/307` 响应头，第一时间持久化捕获 `X-Repo-Commit`、`X-Linked-Etag`（即真实 LFS `SHA-256`）与 `X-Linked-Size`。若捕获到的 `X-Linked-Etag` 在本地 CAS `blobs` 中已 `ready`，**直接中断后续数 GB 下载，秒级复用本地 CAS 对象**！
2. **跨域重定向凭证自动剥离（Cross-Origin Auth Stripping）**：从 `huggingface.co` 跳转至 `cas-bridge.xethub.hf.co`、`*.amazonaws.com` 或 `*.cloudfront.net` 时，必须移除 `Authorization` 请求头（仅保留 URL Query 自带的预签名参数与 `Range` 头），彻底杜绝因双鉴权冲突引发的 `HTTP 400/403` 错误。
3. **动态域名零硬编码限制**：不写死任何特定 CDN/S3 域名正则，天然兼容 Hugging Face Xet 存储集群未来的任意边缘节点演进。

#### 2. 多上游源自动容灾（Multi-Upstream Failover）

针对跨境访问 Hugging Face 偶发阻断或限速的痛点，NeoHub 支持为仓库配置按 `priority` 排序的上游源链（如 **`Peer NeoHub 中心站` → `ModelScope 魔搭` → `Hugging Face 官方`**）：
- **元数据校验对齐**：从备用源（如 ModelScope 或镜像站）回退拉取时，严格校验目标文件的 `SHA-256` 与期望 OID 一致，确保多源混拉绝不引入字节污染或投毒风险；
- **分块级无感故障切换**：在 16 MiB 分块回源过程中，若主源连续出现连接超时、HTTP `429/5xx` 或连续 15 秒传输速率跌破最低健康阈值，调度器只需将未完成的 `chunk_index` 重新投递至次优先级健康上游源并发起 `Range` 请求，**下游正在跟读的 32 台 GPU 节点连接不断、全程零感知**。

---

**导航**：[← 上一篇：03. PostgreSQL + SQLite 双数据库设计](03-database-dual-backend.md) · [文档目录](README.md) · [下一篇：05. NeoStor 多站点集成方案与研发路线图 →](05-neostor-integration-and-roadmap.md)
