# 05. 与 NeoStor 算力/Token 工厂集成方案及研发路线图

> **文档摘要**：本文定义中心算力与 MaaS 平台 **`NeoStor`**（控制面）与分布式部署在各算力区域（以下采用模拟站点 `dc-east`、`dc-west`、`dc-global` 作为示例）的 **`NeoHub`** 实例（重 I/O 数据面）之间的松耦合集成契约，涵盖管理面 REST API、站点 `neostor-agent` 运行时环境变量透明注入、Prometheus 可观测性指标体系以及 M1–M4 四阶段工程实施路线图。

---

## 一、多站点协同总体拓扑：中心控制面 + 站点本地数据面

遵循“控制面全局集中、大流量权重数据面贴近本地内网”的架构原则，`NeoHub` 既可作为独立开源软件被任何外部团队单独部署，也能通过标准化管理契约无缝嵌入 `NeoStor` 多站点 GPU 算力与 Token 工厂体系：

```mermaid
flowchart TB
    subgraph Central["NeoStor 中心控制面 (全局唯一)"]
        MKT["模型广场商品目录 (Model Marketplace & 硬件选卡校验)"]
        SCH["多站点 GPU 实例调度与 MaaS Token 工厂编排器"]
        IAM["多租户权限与计费中心"]
    end

    subgraph Site1["模拟站点 A: dc-east 区域 (25GbE/100GbE 内网)"]
        AG1["neostor-agent (dc-east)"]
        NH1["NeoHub 实例 (neohub.dc-east.internal)"]
        GPU1["租户专属 GPU 容器 & MaaS 共享推理池"]
        ST1["本地 NVMe / RustFS 存储池"]
        NH1 <--> ST1
        AG1 -->|"注入 HF_ENDPOINT & Scoped HF_TOKEN"| GPU1
        GPU1 -->|"内网线速拉取 / 推送私有微调权重"| NH1
    end

    subgraph Site2["模拟站点 B: dc-west 区域 (25GbE/100GbE 内网)"]
        AG2["neostor-agent (dc-west)"]
        NH2["NeoHub 实例 (neohub.dc-west.internal)"]
        GPU2["租户专属 GPU 容器 & MaaS 共享推理池"]
        ST2["本地 NVMe / RustFS 存储池"]
        NH2 <--> ST2
        AG2 -->|"注入 HF_ENDPOINT & Scoped HF_TOKEN"| GPU2
        GPU2 -->|"内网线速拉取"| NH2
    end

    subgraph Site3["模拟站点 C: dc-global 区域 (25GbE/100GbE 内网)"]
        AG3["neostor-agent (dc-global)"]
        NH3["NeoHub 实例 (neohub.dc-global.internal)"]
        GPU3["租户专属 GPU 容器 & MaaS 共享推理池"]
        ST3["本地 NVMe / RustFS 存储池"]
        NH3 <--> ST3
        AG3 -->|"注入 HF_ENDPOINT & Scoped HF_TOKEN"| GPU3
        GPU3 -->|"内网线速拉取"| NH3
    end

    MKT -->|"1. 下发模型预热 & Pin 策略 / 轮询站点就绪度与显存画像"| NH1
    MKT -->|"1. 下发模型预热 & Pin 策略 / 轮询站点就绪度"| NH2
    MKT -->|"1. 下发模型预热 & Pin 策略 / 轮询站点就绪度"| NH3

    SCH -->|"2. 下发容器创建指令与临时受限 Token"| AG1
    SCH -->|"2. 下发容器创建指令"| AG2
    SCH -->|"2. 下发容器创建指令"| AG3

    NH1 <-->|"跨站点断点续传增量复制 (避免重复走跨境公网)"| NH2
    NH1 <-->|"跨站点断点续传增量复制"| NH3
```

### 核心职责边界准则

1. **`NeoStor` 绝不代理或存储任何模型权重字节**：`NeoStor` 只记录“哪个模型在哪个站点已预热就绪 (`ready`)、需要多少 GB 显存、推荐几张什么型号 GPU”。
2. **各站点 `NeoHub` 自治运行**：即便中心控制面与某站点短暂网络抖动，站点本地 `NeoHub` 依然独立响应本地所有在线推理容器的 `HF_ENDPOINT` 拉取请求，保障业务连续性。

---

## 二、控制面管理 API 集成契约（`/api/v1/admin/*`）

`NeoStor` 通过携带管理级 API Key（`Authorization: Bearer nh_admin_...`）调用各站点 `NeoHub` 的管理平面 REST 接口。

### 2.1 模型上架前多站点主动预热（Model Prewarming）

当平台运营在 `NeoStor` 模型广场新增或更新一款主力模型（如 `Qwen/Qwen3-235B-A22B-FP8`）时，`NeoStor` 并发向目标站点（如模拟示例 `dc-east`、`dc-west`、`dc-global`）下发预热并锁定（Pin）指令，确保首个租户点击“一键部署”前权重已 100% 躺在该站点本地 NVMe / RustFS 中。

- **请求**：`POST /api/v1/admin/sync-jobs`

```json
{
  "job_type": "prewarm",
  "repo_type": "model",
  "namespace": "Qwen",
  "repo": "Qwen3-235B-A22B-FP8",
  "revision": "main",
  "allow_patterns": [
    "*.safetensors",
    "*.json",
    "tokenizer*",
    "*.tiktoken",
    "*.md"
  ],
  "ignore_patterns": [
    "*.pt",
    "*.bin",
    "original/*"
  ],
  "pin": true,
  "priority": 100
}
```

- **响应**（`202 Accepted`）：

```json
{
  "job_id": "019418c2-7b3a-7d10-9a44-1f2e3d4c5b6a",
  "status": "pending",
  "resolved_commit_oid": "8c7b6a5f4e3d2c1b0a9f8e7d6c5b4a3f2e1d0c9b",
  "created_at": "2026-12-30T21:58:00Z"
}
```

---

### 2.2 站点缓存就绪度与自动硬件画像查询（Readiness & VRAM Metadata）

`NeoStor` 查询各站点对应模型的缓存完成度，并直接拉取 `NeoHub` 纯 Rust `safetensors`/`GGUF` 解析器自动提取出的真实模型架构与显存估算元数据：

- **请求**：`GET /api/v1/admin/repos/{namespace}/{repo}/status?revision=main`

- **响应**（`200 OK`）：

```json
{
  "namespace": "Qwen",
  "repo": "Qwen3-235B-A22B-FP8",
  "repo_type": "model",
  "requested_revision": "main",
  "commit_oid": "8c7b6a5f4e3d2c1b0a9f8e7d6c5b4a3f2e1d0c9b",
  "cache_status": "ready",
  "is_pinned": true,
  "cached_bytes": 255416328192,
  "total_bytes": 255416328192,
  "progress_pct": 100.0,
  "files_ready": 65,
  "files_total": 65,
  "model_meta": {
    "format": "safetensors",
    "architecture": "Qwen3MoeForCausalLM",
    "total_parameters": 235091845120,
    "parameter_label": "235B",
    "dominant_dtype": "F8_E4M3",
    "weight_size_gb": 237.88,
    "recommended_vram_gb": 288
  },
  "last_synced_at": "2026-12-30T21:55:12Z"
}
```

**业务联动价值**：
1. **秒级启动徽标展示**：`NeoStor` 前端在选区域界面可根据各站点 `cache_status == "ready"` 动态展示“⚡ 本区域已预热（预计 25s 极速拉起）”。
2. **防呆硬件选卡拦截**：利用返回的 `recommended_vram_gb: 288`，当用户试图在单张 80G 显卡甚至 `2x 80G (160G)` 实例上一键部署该模型时，`NeoStor` 可在创建前精准提示至少需要 `4x 80G` 或 `4x 96G/141G` 规格，避免启动后 OOM 失败引起客诉。

---

### 2.3 跨站点点对点复制策略（Cross-Site Push / Pull Replication）

多站点运营中经常遇到两类跨区域同步诉求：
- **公网单点突破、内网多站分发**：海外或具备高速国际出口的站点（如模拟示例 `dc-global`）率先从 Hugging Face 拉完 685 GB 的新模型后，其他区域站点（如 `dc-east`、`dc-west`）无需再去挤跨境公网，直接通过 `replicate_pull` 任务把 `neohub.dc-global.internal` 作为上游源，按 16 MiB 分块断点续传高速同步；
- **企业私有模型跨区灾备/就近推理**：租户在 `dc-east` 微调产出的私有模型推送至本地 `NeoHub` 后，由控制面触发 `replicate_push` 或对端 `replicate_pull` 定向同步至 `dc-west` 站点推理集群。

```json
// POST /api/v1/admin/sync-jobs (在 dc-west 站点触发从 dc-global 站点增量拉取)
{
  "job_type": "replicate_pull",
  "namespace": "deepseek-ai",
  "repo": "DeepSeek-R1",
  "revision": "7f8e9d0c1b2a3f4e5d6c7b8a9f0e1d2c3b4a5f6e",
  "source_upstream": "dc-global-peer-hub",
  "pin": true,
  "priority": 80
}
```

---

### 2.4 租户工作负载短期受限 Token 签发（Scoped Token Provisioning）

为实现严格的多租户资产隔离（允许所有租户读取公共加速缓存，但租户 A 绝不能读取或覆盖租户 B 的私有微调模型），`NeoStor` 在调度容器前调用目标站点 `NeoHub` 签发与实例生命周期绑定的受限 Token：

- **请求**：`POST /api/v1/admin/tokens`

```json
{
  "name": "pod-inst-99281-tenant-acme",
  "ttl_seconds": 86400,
  "scopes": {
    "public_proxy_read": true,
    "projects": {
      "tenant-acme": ["read", "write"]
    }
  }
}
```

---

## 三、计算节点运行时零侵入注入（`neostor-agent`）

在算力节点侧，宿主机上的 `neostor-agent` 在拉起 Docker 容器或 Kubernetes GPU Pod 时，自动将本站点 `NeoHub` 内网地址与受限 Token 注入工作负载环境变量，对镜像内代码实现 **100% 透明加速**：

### 3.1 注入环境变量规范

| 环境变量名 | 注入值示例（以模拟站点 `dc-east` 为例） | 作用说明 |
| :--- | :--- | :--- |
| `HF_ENDPOINT` | `http://neohub.dc-east.internal:8080` | 官方 `huggingface_hub`、`transformers`、`vLLM`、`SGLang`、`hf` CLI 原生识别，所有元数据与权重流量自动重定向至站点本地 `NeoHub` |
| `HF_TOKEN` | `nh_w_xxxxxxxxxxxxxxxxxxxxxxxxxxxx` | 自动携带租户级受限凭证，既可拉取公共缓存模型，也可无缝读写租户专属私有 Project |
| `HF_HUB_ENABLE_HF_TRANSFER` | `1` *(推荐面向大带宽节点开启)* | 激活 Rust 编写的 `hf_transfer` 高并发多 Range 下载器，与 `NeoHub` 零拷贝 `206 Partial Content` 配合轻松跑满单机 25GbE/100GbE 带宽 |

### 3.2 两大业务场景收益闭环

1. **租户专属 GPU 实例 / 一键部署场景**：
   - 用户通过 SSH 进入容器后直接执行 `hf download meta-llama/Llama-3.3-70B-Instruct` 或启动自定义训练脚本，无需配置任何科学上网代理或手动拷贝权重，直接获得 **2~8 GB/s** 的集群内网极速体验；
   - 微调完成后执行 `hf upload tenant-acme/llama3-70b-lora ./output`，权重秒级归档至本地私有 CAS 存储。
2. **平台共享 MaaS / Token 工厂弹性扩容场景**：
   - 当在线 API 队列积压触发 `NeoStor` 自动横向扩容 16 个 `SGLang` / `vLLM` 推理 Pod 时：
     - 若模型已预热，16 个副本同时从本地 `NeoHub` 高速读取，数十秒内完成加载并挂载至推理网关；
     - 即便遭遇未预热的长尾新模型突发并发启动，`NeoHub` 的 **Singleflight + 16 MiB 分块流式穿透** 也能将 16 个副本收敛为 1 条上游回源流并实时边拉边发，彻底保护站点公网出口不被打爆。

---

## 四、可观测性与 Prometheus 监控指标契约（`/metrics`）

每个 `NeoHub` 实例在管理端口原生暴露符合 OpenMetrics / Prometheus 规范的 `/metrics` 端点，供本地监控系统与 `NeoStor` 运维大盘统一采集：

| 指标名称 | 类型 | 核心标签 (Labels) | 工程含义与告警/运营价值 |
| :--- | :--- | :--- | :--- |
| `neohub_cache_hit_bytes_total` | `Counter` | `site`, `mode` (`hit` \| `stream_through`) | **核心 ROI 指标**：累计由本地缓存与流式合并直接服务下游 GPU 节点的字节数（直观核算节省的公网带宽流量） |
| `neohub_upstream_fetch_bytes_total` | `Counter` | `site`, `upstream`, `status` | 实际向外部上游（HF / ModelScope / Peer）拉取消耗的字节总量；结合上项可实时计算**流量放大节省比** |
| `neohub_active_transfers` | `Gauge` | `direction` (`downstream` \| `upstream`), `mode` | 当前正在进行的并发下载/回源流数量，用于监测集群并发冷启动洪峰 |
| `neohub_storage_used_bytes` | `Gauge` | `backend`, `state` (`ready` \| `staging` \| `pinned`) | CAS 存储池各状态物理空间占用字节数（当 `pinned` 占比逼近高水位线时触发扩容告警） |
| `neohub_storage_capacity_bytes` | `Gauge` | `backend` | 存储池配置或文件系统探测到的总可用容量上限 |
| `neohub_singleflight_coalesced_total` | `Counter` | `site` | 被 Singleflight 引擎成功拦截并合并到活跃回源流中的并发重复请求次数 |
| `neohub_gc_evicted_bytes_total` | `Counter` | `site` | 高低水位线 LRU GC 累计清理释放的冷缓存字节数 |
| `neohub_sync_jobs_total` | `Counter` | `job_type`, `status` | 预热、跨站复制、离线导入任务的成功/失败统计 |
| `neohub_http_request_duration_seconds` | `Histogram` | `route`, `method`, `status` | 元数据接口（P99 目标 `< 15ms`）与首字节响应时间（TTFB）延迟分布 |

---

## 五、四阶段工程研发路线图（M1 – M4 Roadmap）

NeoHub 遵循**“先打穿核心协议与双库底座，再交付流式穿透与全栈控制台，逐步完善企业私有托管与多站点协同”**的敏捷迭代节奏，划分为四个清晰可验收的里程碑：

```mermaid
flowchart LR
    M1["M1: 双数据库 + CAS 底座 + HF 透明拉取 MVP"] --> M2["M2: Singleflight 流式穿透 + 模型探针 + Dioxus 0.7 控制台"]
    M2 --> M3["M3: 私有权重上传 (LFS/Commit) + 多租户 RBAC 与审计"]
    M3 --> M4["M4: 跨站点复制 + 离线 Bundle + NeoStor 多站点生产集成"]
```

### Milestone 1 (M1)：双数据库底座 + CAS 存储 + HF 透明拉取代理 MVP
- **核心研发内容**：
  - 搭建 Cargo Workspace 六层脚手架与 CI 双数据库测试流水线；
  - 完成 `crates/db`：`enum DbPool`（PostgreSQL + SQLite WAL 读写分离连接池）及首版核心迁移脚本；
  - 完成 `crates/storage` 基础层：基于 `OpenDAL` (`fs` + `s3`) 的两级扇出 CAS 写入、`SHA-256` 强校验与原子提交；
  - 完成 `crates/hf-api` 拉取链路：`/api/models/{ns}/{repo}`、`HEAD/GET /{ns}/{repo}/resolve/{rev}/{*path}`（完整支持 RFC 9110 `Range` `206 Partial Content`、`X-Repo-Commit`、`X-Linked-Etag`）及 **HF Xet / CAS-Bridge 跨域重定向凭证剥离**。
- **里程碑验收标准（DoD）**：
  - 单二进制在 SQLite 和 PostgreSQL 两种模式下均可一键启动；
  - 真实 GPU 节点设置 `HF_ENDPOINT` 后，使用 `hf download`、`hf_transfer`、`vLLM` 和 `SGLang` 零报错拉取 Hugging Face 模型，二次拉取 100% 命中本地内网缓存。

### Milestone 2 (M2)：Singleflight 流式穿透引擎 + 纯 Rust 模型探针 + Dioxus 0.7 Web 控制台
- **核心研发内容**：
  - 实现 **Singleflight + 16 MiB Chunk Bitmap + `tokio::sync::watch` 边拉边发流式穿透引擎** 及基于 `blob_chunks` 的崩溃断点续传；
  - 实现纯 Rust `safetensors` 与 `GGUF` 流式头部解析器，自动填充参数规模、量化精度分布与推荐显存（VRAM）；
  - 实现高低水位线 LRU 自动垃圾回收器（含 `is_pinned` 免驱逐保护与访问热度内存微批刷盘）；
  - 基于 **`Dioxus 0.7 Fullstack`** 交付纯 Rust Web 管理控制台：实时吞吐/命中率仪表盘、模型仓库卡片列表、Model Card Markdown 渲染器、目录树与张量元数据详情页、手动预热任务管理界面。
- **里程碑验收标准（DoD）**：
  - 模拟 32 个并发客户端同时拉取未缓存的多 GB 分片，验证上游仅产生 1 份回源流量且所有客户端实时边拉边发无超时；
  - Web 控制台流畅浏览缓存模型卡片并准确展示 `safetensors` 参数量与显存估算。

### Milestone 3 (M3)：私有模型上传（Git LFS Batch / Commit NDJSON）+ 多租户 RBAC 与安全审计
- **核心研发内容**：
  - 完整实现 `preupload`、Git LFS Batch API（含全局 CAS 秒传去重）、流式 LFS `PUT` 接收与 `POST /api/models/{ns}/{repo}/commit/{rev}` NDJSON 原子版本提交协议；
  - 落地 `users`、`projects`（公开/私有可见性与存储配额）、`project_members` 四级角色权限矩阵与 `nh_...` Scoped Access Token 鉴权体系；
  - 落地全链路 `audit_events` 访问审计日志与完整 Prometheus `/metrics` 指标暴露。
- **里程碑验收标准（DoD）**：
  - 官方 `hf upload` 与 Python `HfApi().upload_folder()` 可直接向私有命名空间推送百 GB 级微调模型，未授权 Token 访问返回标准 `401/403`，相同底座分片实现零传输秒传。

### Milestone 4 (M4)：跨站点断点续传复制 + 涉密离线 Bundle + NeoStor 多站点生产集成
- **核心研发内容**：
  - 实现多上游源（Peer NeoHub / ModelScope / Hugging Face）健康探测与分块级无感自动故障切换（Failover）；
  - 实现跨站点 Push/Pull 增量复制策略与 `neohub-server bundle export / import` 涉密离线环境归档工具；
  - 交付 `/api/v1/admin/*` 全套平台管理契约，完成与 **`NeoStor`** 中心控制面及多站点（如 `dc-east` / `dc-west` / `dc-global`）`neostor-agent` 的端到端联调（上架预热、显存自动回填、运行时 `HF_ENDPOINT` + 短期受限 Token 自动注入）。
- **里程碑验收标准（DoD）**：
  - `NeoStor` 模型广场上架新模型后自动触发多站点预热并回填 VRAM 规格，租户一键部署与 MaaS 推理池扩容全部通过站点本地 `NeoHub` 内网线速完成冷启动。

---

**导航**：[← 上一篇：04. CAS 存储引擎与 HF 协议规范](04-storage-and-hf-protocol.md) · [返回文档目录](README.md) · [下一篇：06. 完整工程开发计划与里程碑验收清单 →](06-development-plan.md)
