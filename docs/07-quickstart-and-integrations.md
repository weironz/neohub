# 07. 快速入门指南：控制台、`neohub-cli`、Hugging Face (`hf`) 与 `NeoStor` 对接

> 本指南面向平台运维、算法工程师与算力平台研发，完整覆盖 **NeoHub 服务端启动与账号安全**、**`neohub-cli` 远程管理与 MCP 接入**、**Hugging Face CLI (`hf`) / SDK / vLLM / SGLang 认证与上传下载**，以及 **`NeoStor` 算力平台控制面对接规范**。  
> 文中域名与地址均为示例占位符（如 `https://neohub.example.com`、`http://neohub.dc-east.internal:8080`），实际使用时请替换为你的站点地址。

---

## 一、快速启动与 Web 控制台初始化

### 1.1 启动服务端

#### 方式 A：单机 Docker Compose（SQLite WAL + 本地 CAS）

```bash
# 准备环境变量（首次建议设置强密码与管理员 Token）
cat > .env <<'EOF'
NEOHUB_VERSION=v0.0.3
NEOHUB_SITE_ID=dc-east
NEOHUB_ADMIN_USERNAME=admin
NEOHUB_ADMIN_PASSWORD=ChangeMe_StrongPass123
NEOHUB_ADMIN_TOKEN=nh_admin_replace_with_random_hex
EOF

docker compose up -d
```

#### 方式 B：单二进制直跑

```bash
export NEOHUB_SITE_ID=dc-east
export NEOHUB_ADMIN_USERNAME=admin
export NEOHUB_ADMIN_PASSWORD=ChangeMe_StrongPass123
export NEOHUB_ADMIN_TOKEN=nh_admin_replace_with_random_hex

neohub serve \
  --listen 0.0.0.0:8080 \
  --db-url "sqlite:///var/lib/neohub/meta.db?mode=rwc" \
  --storage-fs-root "/var/lib/neohub/cas"
```

验证服务健康：

```bash
curl -fsS https://neohub.example.com/healthz
# {"status":"ok","version":"0.0.3","site_id":"dc-east","db_dialect":"sqlite","storage_backend":"fs"}
```

### 1.2 登录控制台、修改密码与外观设置

1. 浏览器打开 `https://neohub.example.com` 进入原生登录页。
2. 支持两种登录方式：
   - **账号密码**：使用初始化的 `admin` 账号与密码登录（签发 `HttpOnly` + `SameSite=Lax` + `Secure` 会话 Cookie，默认 24 小时有效）。
   - **管理员令牌**：使用 `NEOHUB_ADMIN_TOKEN` 或后续签发的 `nh_a_*` 管理员 Token 登录。
3. **首次登录建议立即修改密码**：进入左侧菜单 **治理与安全 → 账号管理 (`/-/account`)**，在「修改当前账号密码」卡片中更新管理员密码；同一页面也支持创建额外管理员/普通账号、重置任意账号密码、启用/禁用或删除账号（内置防误锁保护：禁止禁用、降权或删除最后一个活跃管理员）。
4. **主题与语言切换**：登录页右上角与左侧导航栏底部均提供：
   - **主题切换**：默认**浅色 (`Light`)**，支持切换**暗色 (`Dark`)** 与**跟随系统 (`Auto`)**，自动持久化至浏览器 `localStorage`。
   - **界面语言**：支持 **中文 / EN** 一键实时切换。

---

## 二、`neohub-cli` 快速入门

`neohub-cli` 是独立的轻量远程管理客户端（无数据库/Web 服务端依赖），同时内置本地 **stdio MCP Server**。

### 2.1 安装

从 GitHub Releases 下载对应版本的预编译静态二进制：

```bash
VERSION=v0.0.3
curl -fsSL "https://github.com/weironz/neohub/releases/download/${VERSION}/neohub-cli-${VERSION}-linux-x86_64" \
  -o /usr/local/bin/neohub-cli
chmod +x /usr/local/bin/neohub-cli
neohub-cli --version
```

### 2.2 认证配置

`neohub-cli` 通过环境变量（或命令行 `--endpoint` / `--token` 参数）进行 Bearer Token 认证：

```bash
export NEOHUB_ENDPOINT="https://neohub.example.com"
export NEOHUB_TOKEN="nh_a_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
```

> **提示**：可在 Web 控制台 **访问令牌 (`/-/tokens`)** 中签发专用管理员 Token（勾选 `Admin`），避免长期分发根 `NEOHUB_ADMIN_TOKEN`。

### 2.3 常用命令速查

所有命令均支持 `--json` 输出结构化 JSON，便于脚本与 CI/CD 解析：

```bash
# 1. 健康检查与当前身份
neohub-cli health
neohub-cli whoami

# 2. 查看全站运行指标（命中率、节省出口带宽、CAS 水位线、队列状态）
neohub-cli stats

# 3. 仓库浏览、就绪状态与 Pin（免 LRU GC 驱逐）
neohub-cli repo list --kind model
neohub-cli repo list --search Qwen
neohub-cli repo status Qwen/Qwen2.5-7B-Instruct
neohub-cli repo pin Qwen/Qwen2.5-7B-Instruct
neohub-cli repo unpin Qwen/Qwen2.5-7B-Instruct

# 4. 后台预热与跨站点复制任务
neohub-cli sync prewarm Qwen/Qwen2.5-7B-Instruct --revision main --pin
neohub-cli sync prewarm deepseek-ai/DeepSeek-R1 --allow "*.safetensors,*.json" --ignore "*.bin"
neohub-cli sync list
neohub-cli sync get <job-uuid>
neohub-cli sync cancel <job-uuid>
neohub-cli sync retry <job-uuid>

# 5. 项目、访问令牌、上游源与运维
neohub-cli project list
neohub-cli project create tenant-ai --visibility private --kind hosted --quota-gb 500
neohub-cli token list
neohub-cli token issue ci-uploader --ttl-hours 168 --projects "tenant-ai:read,write"
neohub-cli token revoke <token-uuid>
neohub-cli upstream list
neohub-cli upstream probe <upstream-uuid>
neohub-cli gc run
neohub-cli audit list --action repo.pull --limit 20
```

### 2.4 接入 AI Agent（MCP 协议）

- **方式 1：本地 stdio MCP**（推荐在 IDE / Coding Agent 中使用）：

```json
{
  "mcpServers": {
    "neohub": {
      "command": "neohub-cli",
      "args": ["mcp"],
      "env": {
        "NEOHUB_ENDPOINT": "https://neohub.example.com",
        "NEOHUB_TOKEN": "nh_a_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
      }
    }
  }
}
```

- **方式 2：远程 Streamable HTTP MCP**（挂载在管理端口 `admin_listen` 的 `/mcp`）：

```bash
curl -fsS -X POST "http://neohub.dc-east.internal:9090/mcp" \
  -H "Authorization: Bearer ${NEOHUB_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

---

## 三、Hugging Face CLI (`hf`)、Python SDK 与推理引擎使用

NeoHub 原生兼容 Hugging Face Hub HTTP / Git LFS / NDJSON Commit 协议，**无需修改任何业务代码**，只需切换 `HF_ENDPOINT` 即可获得内网高速分发与私有模型托管能力。

### 3.1 安装客户端工具

```bash
pip install -U "huggingface_hub[cli]"
# 验证 CLI（新版为 hf，旧版为 huggingface-cli，均完全兼容）
hf version
```

### 3.2 环境变量与登录认证

1. 在 NeoHub Web 控制台 **访问令牌 (`/-/tokens`)** 中签发令牌：
   - **仅拉取公开/代理模型**：勾选 `公开代理只读 (Public Read)` 即可。
   - **拉取/上传私有模型**：先在 **项目与配额 (`/-/projects`)** 创建私有命名空间（如 `team-llm`），再签发携带 `team-llm:read,write` 的作用域令牌。
2. 在客户端配置端点与令牌：

```bash
export HF_ENDPOINT="https://neohub.example.com"
export HF_TOKEN="nh_w_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"

# 可选：持久化登录态（写入 ~/.cache/huggingface/token）
hf auth login --token "$HF_TOKEN"

# 验证认证身份（对接 NeoHub /api/whoami-v2）
hf auth whoami
```

### 3.3 下载模型与数据集

```bash
# 下载公开代理模型（首次回源后自动写入 CAS，同机房后续节点内网线速命中）
hf download Qwen/Qwen2.5-0.5B-Instruct --local-dir ./models/qwen2.5-0.5b

# 仅下载指定权重与配置，跳过冗余旧格式
hf download Qwen/Qwen2.5-7B-Instruct \
  --include "*.safetensors" "*.json" "tokenizer*" \
  --exclude "*.bin" "*.pt" \
  --local-dir ./models/qwen2.5-7b

# 下载私有托管模型（需令牌具备对应命名空间 read 权限）
hf download team-llm/my-finetuned-model --local-dir ./models/my-finetuned-model

# 下载数据集
hf download --repo-type dataset team-llm/sft-corpus --local-dir ./datasets/sft-corpus
```

### 3.4 上传私有模型与数据集

> **重要提示**：新版 `huggingface_hub` 客户端默认可能尝试启用 Xet 上传通道。向私有化 NeoHub 上传文件时，请设置 `HF_HUB_DISABLE_XET=1` 以走标准 Git LFS Batch + NDJSON Commit 协议。

```bash
export HF_ENDPOINT="https://neohub.example.com"
export HF_TOKEN="nh_w_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
export HF_HUB_DISABLE_XET=1

# 1. 创建私有仓库（若项目命名空间已存在，也可由 upload 自动创建）
hf repo create team-llm/qwen2.5-7b-sft --type model --private

# 2. 上传整个 checkpoint 目录
hf upload team-llm/qwen2.5-7b-sft ./checkpoints/step-4000 \
  --commit-message "Upload step-4000 safetensors checkpoint"

# 3. 上传单个文件
hf upload team-llm/qwen2.5-7b-sft ./README.md README.md

# 4. 上传数据集
hf repo create team-llm/eval-bench --type dataset --private
hf upload --repo-type dataset team-llm/eval-bench ./eval_data
```

上传完成后，可在 NeoHub Web 控制台 **模型库 (`/-/models`)** 查看自动解析的 `safetensors` / `GGUF` 参数规模、精度分布与推荐显存，并渲染 `README.md` 模型卡片。

### 3.5 Python SDK（`huggingface_hub` / `transformers`）

```python
import os
os.environ["HF_ENDPOINT"] = "https://neohub.example.com"
os.environ["HF_TOKEN"] = "nh_w_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
os.environ["HF_HUB_DISABLE_XET"] = "1"

from huggingface_hub import snapshot_download, HfApi

# 下载快照
local_path = snapshot_download(
    repo_id="Qwen/Qwen2.5-7B-Instruct",
    allow_patterns=["*.safetensors", "*.json"],
)
print("Downloaded to:", local_path)

# 上传目录
api = HfApi()
api.create_repo(repo_id="team-llm/demo-sft", repo_type="model", private=True, exist_ok=True)
api.upload_folder(
    folder_path="./checkpoints/latest",
    repo_id="team-llm/demo-sft",
    repo_type="model",
)
```

### 3.6 `vLLM` / `SGLang` 零改造极速冷启动

```bash
export HF_ENDPOINT="http://neohub.dc-east.internal:8080"
export HF_TOKEN="nh_w_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"

# vLLM
vllm serve Qwen/Qwen2.5-72B-Instruct --tensor-parallel-size 4

# SGLang
python3 -m sglang.launch_server --model-path deepseek-ai/DeepSeek-R1 --tp 8
```

---

## 四、`NeoStor` 算力平台对接指引

在整体架构中，**`NeoStor` 是算力与 MaaS 控制面**（负责模型广场目录、GPU 容器调度、租户计费），**`NeoHub` 是各机房/站点的重 I/O 模型分发数据面**。中心控制面永不经手模型权重字节流，双方通过轻量 HTTP REST API 协同。

### 4.1 站点与凭据配置

在 `NeoStor` 侧为每个算力站点（Cluster / Region）维护一份 NeoHub 站点配置（示例）：

```toml
# NeoStor 站点配置示例（按实际站点增删）
[neohub.sites.dc-east]
# NeoStor 控制面调用的管理地址（可经内网或 HTTPS 网关）
admin_endpoint = "https://neohub-dc-east.example.com"
# 注入给该站点 GPU Pod/容器的内网地址（优先走机房内网 10G/100G 链路）
internal_hf_endpoint = "http://neohub.dc-east.internal:8080"
# 专用于 NeoStor 控制面的管理员 Token（仅保存在 NeoStor Secret Store 中）
admin_token = "nh_a_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
```

### 4.2 典型集成闭环（四步法）

```mermaid
sequenceDiagram
    participant NS as NeoStor 控制面
    participant NH as NeoHub (站点实例)
    participant POD as GPU 推理 Pod (vLLM/SGLang)

    NS->>NH: 1. POST /api/v1/admin/sync-jobs (下发模型预热 + Pin)
    NS->>NH: 2. GET /api/v1/admin/repos/{ns}/{repo}/status (轮询就绪率)
    NS->>NH: 3. POST /api/v1/admin/tokens (签发短效 Scoped Token)
    NS->>POD: 4. 注入 HF_ENDPOINT + HF_TOKEN 启动推理容器
    POD->>NH: 内网线速拉取模型权重 (Singleflight + CAS 命中)
```

#### 步骤 1：上架模型或调度前触发后台预热

```bash
curl -fsS -X POST "${NEOHUB_ADMIN_ENDPOINT}/api/v1/admin/sync-jobs" \
  -H "Authorization: Bearer ${NEOHUB_ADMIN_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{
    "job_type": "prewarm",
    "repo_type": "model",
    "namespace": "Qwen",
    "repo": "Qwen2.5-72B-Instruct",
    "revision": "main",
    "allow_patterns": ["*.safetensors", "*.json", "tokenizer*"],
    "ignore_patterns": ["*.bin", "*.pt"],
    "pin": true,
    "priority": 100
  }'
```

返回 `{ "job_id": "...", "status": "pending" }`，可通过 `GET /api/v1/admin/sync-jobs/{job_id}` 追踪实时进度（`progress_bytes` / `total_bytes` / `status`）。

#### 步骤 2：调度器决策前探测站点缓存就绪度

`NeoStor` 调度器可在多个站点间查询目标模型的缓存完整度，优先将推理实例调度至 `cache_status == "ready"` 的机房：

```bash
curl -fsS "${NEOHUB_ADMIN_ENDPOINT}/api/v1/admin/repos/Qwen/Qwen2.5-72B-Instruct/status?revision=main" \
  -H "Authorization: Bearer ${NEOHUB_ADMIN_TOKEN}"
```

响应示例：

```json
{
  "repo": "Qwen/Qwen2.5-72B-Instruct",
  "revision": "main",
  "cache_status": "ready",
  "cached_files": 42,
  "total_files": 42,
  "cached_bytes": 145203814400,
  "total_bytes": 145203814400,
  "is_pinned": true
}
```

#### 步骤 3：为每个推理/训练实例签发最小权限短效 Token

**切勿将 `NEOHUB_ADMIN_TOKEN` 直接注入用户容器！** `NeoStor` 应在创建 Pod 时动态签发一个带 `ttl_seconds` 与命名空间限制的短效令牌：

```bash
curl -fsS -X POST "${NEOHUB_ADMIN_ENDPOINT}/api/v1/admin/tokens" \
  -H "Authorization: Bearer ${NEOHUB_ADMIN_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{
    "name": "pod-inst-9f82a",
    "ttl_seconds": 86400,
    "scopes": {
      "is_admin": false,
      "public_proxy_read": true,
      "global": [],
      "projects": {
        "tenant-acme": ["read"]
      }
    }
  }'
```

将返回的 `token` 与站点内网地址注入 GPU 容器环境变量：

```yaml
env:
  - name: HF_ENDPOINT
    value: "http://neohub.dc-east.internal:8080"
  - name: HF_TOKEN
    value: "<response.token>"
  - name: HF_HUB_DISABLE_XET
    value: "1"
```

当 Pod 销毁或租户回收时，调用 `DELETE /api/v1/admin/tokens/{id}` 立即吊销令牌。

#### 步骤 4：热模型 Pin 保护与监控指标采集

- **Pin / Unpin**：当模型在 `NeoStor` 模型广场上架为常驻推理模型时调用 `POST /api/v1/admin/repos/{ns}/{repo}/pin` 防止被 LRU GC 驱逐；下架后调用 `DELETE /api/v1/admin/repos/{ns}/{repo}/pin` 释放空间回收资格。
- **Prometheus `/metrics` 采集**：`/metrics` 接口默认受管理员 Bearer Token 保护，在 Prometheus `scrape_configs` 中配置 `authorization` 即可：

```yaml
scrape_configs:
  - job_name: "neohub-dc-east"
    metrics_path: "/metrics"
    scheme: "https"
    authorization:
      type: "Bearer"
      credentials_file: "/etc/prometheus/secrets/neohub_admin_token"
    static_configs:
      - targets: ["neohub-dc-east.example.com"]
```

---

## 五、常见问题排查

| 现象 | 排查要点 |
| :--- | :--- |
| `hf upload` 报 404 或 Xet 错误 | 确认已设置 `export HF_HUB_DISABLE_XET=1`，并确认目标命名空间已创建且当前 `HF_TOKEN` 具备 `write` 权限。 |
| `neohub-cli` 返回 `401 Unauthorized` | 检查 `NEOHUB_TOKEN` 是否有效、未过期，且具备 `Admin` 权限（`nh_a_*` 或 `NEOHUB_ADMIN_TOKEN`）。 |
| 登录 Web 控制台提示账号或密码错误 | 确认账号 `is_active = true` 且为系统管理员（普通用户不可登录管理控制台）；如遗忘密码，可用 `NEOHUB_ADMIN_TOKEN` 登录并在「账号管理」页重置密码。 |
| `/metrics` 或 `/api/ui/*` 返回 `401` | 这是安全默认行为：`/api/ui/*` 需 Web 会话 Cookie 或管理员 Bearer Token；`/metrics` 需管理员 Bearer Token。 |

---

**导航**：[返回文档中心](README.md) · [返回项目主页](../README.md)
