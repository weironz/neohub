# 08. `neohub` CLI 下载安装与基本使用

> 本文档面向平台运维、算法工程师与开发人员，介绍 NeoHub 远程管理客户端 **`neohub`**（包名 `neohub-cli`）的下载安装、认证配置、常用命令、MCP 接入与故障排查。  
> 服务端二进制为 **`neohub-server`**；远程 CLI 与本地 stdio MCP 客户端为 **`neohub`**。两者互不依赖，CLI 可安装在任意可访问 NeoHub 管理端口的机器上。

---

## 一、支持平台与准备

| 项目 | 说明 |
| :--- | :--- |
| 预编译平台 | Linux x86_64（glibc 单文件可执行，无数据库/Web/OpenDAL 依赖） |
| 运行依赖 | 无（`neohub` 为独立二进制；一键安装脚本依赖 `curl`） |
| 网络要求 | 安装时需能访问 GitHub Releases；运行时可访问 NeoHub 管理面地址 |
| 管理端地址 | 合并监听模式下为 `http://<host>:8080`；双监听模式下为 **`admin_listen`（默认 `9090`）**。CLI 的 `/api/v1/admin/*` 与 MCP 能力走管理面，若指向纯数据面端口会返回 400/404 |

---

## 二、一键安装（`curl | sh`）

推荐使用安装脚本，自动识别最新 Release、下载 `linux-x86_64` 二进制、校验 `SHA256SUMS` 并安装：

```bash
curl -fsSL https://raw.githubusercontent.com/weironz/neohub/main/scripts/install.sh | sh
```

安装完成后直接验证：

```bash
neohub --version
neohub --help
```

### 2.1 常用安装方式

```bash
# 安装指定版本（推荐生产环境锁定版本）
curl -fsSL https://raw.githubusercontent.com/weironz/neohub/main/scripts/install.sh | sh -s -- v0.0.4

# 安装到自定义目录（无需 root）
curl -fsSL https://raw.githubusercontent.com/weironz/neohub/main/scripts/install.sh \
  | NEOHUB_INSTALL_DIR="$HOME/bin" sh

# 以 root 身份直接安装到 /usr/local/bin
curl -fsSL https://raw.githubusercontent.com/weironz/neohub/main/scripts/install.sh | sudo sh
```

### 2.2 脚本行为与环境变量

| 环境变量 / 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `NEOHUB_VERSION` 或第一个位置参数 | 最新 GitHub Release | 版本 tag，支持 `v0.0.4` 或 `0.0.4` |
| `NEOHUB_INSTALL_DIR` | root 或 `/usr/local/bin` 可写时为 `/usr/local/bin`，否则 `~/.local/bin` | 安装目录，不存在会自动创建 |
| `NEOHUB_REPO` | `weironz/neohub` | 用于镜像/私有 fork 场景覆盖 GitHub 仓库 slug |

脚本执行流程：

1. 校验操作系统（Linux）与架构（`x86_64` / `amd64`）；
2. 未指定版本时通过 GitHub `/releases/latest` 重定向解析最新 tag；
3. 下载 `neohub-<tag>-linux-x86_64`（兼容旧版资产名 `neohub-cli-<tag>-linux-x86_64`，见下方说明）；
4. 下载同版本 `SHA256SUMS` 并校验二进制 SHA-256；
5. 安装为 `<INSTALL_DIR>/neohub`（权限 `0755`），并提示是否需要补充 `PATH`。

> **版本兼容说明**：自 `v0.0.4` 起 CLI 发布资产名为 `neohub-<tag>-linux-x86_64`；`v0.0.3` 及更早版本沿用的是 `neohub-cli-<tag>-linux-x86_64`。安装脚本会自动回退到旧资产名，因此对 `v0.0.3` 也能一键安装（该版本二进制 `--version` 仍显示 `neohub-cli 0.0.3`，升级到新版本后显示 `neohub <version>`）。

### 2.3 手动安装

如无法执行远程脚本，可手动下载 Release 资产：

```bash
VERSION=v0.0.4   # 以实际发布 tag 为准；v0.0.3 及更早请改用 ASSET="neohub-cli-${VERSION}-linux-x86_64"
ASSET="neohub-${VERSION}-linux-x86_64"
BASE="https://github.com/weironz/neohub/releases/download/${VERSION}"

curl -fsSL "${BASE}/${ASSET}" -o "${ASSET}"
curl -fsSL "${BASE}/SHA256SUMS" -o SHA256SUMS
sha256sum -c SHA256SUMS --ignore-missing   # 仅校验已下载的 ${ASSET}，文件名须与 SHA256SUMS 条目一致

install -m 0755 "${ASSET}" /usr/local/bin/neohub
neohub --version
```

也可下载归档 `neohub-${VERSION}-linux-x86_64.tar.gz` 解压后取其中的 `neohub-${VERSION}-linux-x86_64/neohub`。

> 注意：服务端二进制 `neohub-server` 与 Web 控制台静态资源 `public/` 位于 `neohub-server-${VERSION}-linux-x86_64.tar.gz`；生产环境推荐直接使用官方容器镜像（见 [07 快速入门指南](07-quickstart-and-integrations.md) 与 `deploy/docker-compose/` 模板）。

### 2.4 升级与卸载

```bash
# 升级到最新版：重新执行一键安装即可（覆盖原二进制）
curl -fsSL https://raw.githubusercontent.com/weironz/neohub/main/scripts/install.sh | sh

# 升级到指定版本
curl -fsSL https://raw.githubusercontent.com/weironz/neohub/main/scripts/install.sh | sh -s -- v0.0.4

# 卸载
rm -f /usr/local/bin/neohub      # 或你的 NEOHUB_INSTALL_DIR 下的 neohub
```

CLI 不保存本地配置文件，状态全部来自环境变量/命令行参数与远端服务端，卸载无残留配置。

---

## 三、配置与认证

`neohub` 通过环境变量或全局参数指定服务端地址与访问令牌：

```bash
export NEOHUB_ENDPOINT="http://neohub.example.com:9090"   # 管理面地址（见第一节说明）
export NEOHUB_TOKEN="nh_a_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
```

等价命令行参数（对所有子命令生效）：

```bash
neohub --endpoint "http://neohub.example.com:9090" --token "nh_a_xxxx..." health
neohub --endpoint ... --token ... --json stats   # 输出原始 JSON，便于脚本解析
neohub --timeout-secs 60 stats                    # 自定义请求超时（默认 30s）
```

令牌获取方式：

- **根管理员令牌**：服务端 `.env` / 配置中的 `NEOHUB_ADMIN_TOKEN`；
- **专用 Token（推荐）**：登录 Web 控制台 **访问令牌 (`/-/tokens`)** 签发带作用域的 Token，管理员能力需勾选 `Admin`；普通模型拉取/上传可签发 `Public Read` 或项目级 `ns:read,write` Token。

验证连通性与当前身份：

```bash
neohub health      # GET /healthz
neohub whoami      # GET /api/whoami-v2
```

---

## 四、常用命令速查

所有命令均支持 `--json` 输出结构化 JSON。以下示例默认已配置 `NEOHUB_ENDPOINT` 与 `NEOHUB_TOKEN`：

```bash
# 1. 健康检查、当前身份与全站大盘
neohub health
neohub whoami
neohub stats                 # 别名：neohub dashboard

# 2. 仓库浏览、状态与 Pin（免 LRU GC 驱逐）
neohub repo list --kind model
neohub repo list --search Qwen
neohub repo status Qwen/Qwen2.5-7B-Instruct
neohub repo pin Qwen/Qwen2.5-7B-Instruct
neohub repo unpin Qwen/Qwen2.5-7B-Instruct

# 3. 后台预热与跨站点复制任务
neohub sync prewarm Qwen/Qwen2.5-7B-Instruct --revision main --pin
neohub sync prewarm deepseek-ai/DeepSeek-R1 --allow "*.safetensors,*.json" --ignore "*.bin"
neohub sync list
neohub sync get <job-uuid>
neohub sync cancel <job-uuid>
neohub sync retry <job-uuid>

# 4. 项目（命名空间）与配额
neohub project list
neohub project create tenant-ai --visibility private --kind hosted --quota-gb 500

# 5. 访问令牌管理
neohub token list
neohub token issue ci-uploader --ttl-hours 168 --projects "tenant-ai:read,write"
neohub token revoke <token-uuid>

# 6. 上游源与探测
neohub upstream list
neohub upstream probe <upstream-uuid>

# 7. 运维与审计
neohub gc run
neohub audit list --action repo.pull --limit 20
```

> 各子命令的完整参数以 `neohub <command> --help` 为准，例如 `neohub sync prewarm --help`、`neohub token issue --help`。

---

## 五、接入 AI Agent（MCP 协议）

### 5.1 本地 stdio MCP（推荐 IDE / Coding Agent 使用）

`neohub mcp` 启动本地 stdio MCP Server，通过 HTTP 转发至远端 NeoHub：

```json
{
  "mcpServers": {
    "neohub": {
      "command": "neohub",
      "args": ["mcp"],
      "env": {
        "NEOHUB_ENDPOINT": "http://neohub.example.com:9090",
        "NEOHUB_TOKEN": "nh_a_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
      }
    }
  }
}
```

若 `neohub` 安装在非默认 `PATH` 目录，`command` 请填写绝对路径（如 `/root/.local/bin/neohub`）。

### 5.2 远程 Streamable HTTP MCP

服务端管理面同时挂载 `/mcp`（与数据面物理隔离，Bearer 管理员鉴权），可直接用 `curl` 验证：

```bash
curl -fsS -X POST "http://neohub.example.com:9090/mcp" \
  -H "Authorization: Bearer ${NEOHUB_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

---

## 六、常见问题排查

| 现象 | 排查要点 |
| :--- | :--- |
| `sh: neohub: command not found` | 安装目录未加入 `PATH`。脚本默认在非 root 且 `/usr/local/bin` 不可写时安装到 `~/.local/bin`，执行 `export PATH="$HOME/.local/bin:$PATH"` 或使用 `NEOHUB_INSTALL_DIR=/usr/local/bin sudo sh` 重装 |
| 安装脚本报 `curl: command not found` | 先安装 `curl`（Debian/Ubuntu：`apt-get install -y curl`；RHEL 系：`yum install -y curl`） |
| 无法访问 GitHub / 下载超时 | 配置代理或使用内网镜像后手动下载 Release 资产；也可设置 `NEOHUB_REPO` 指向镜像仓库的 fork 并通过 `NEOHUB_VERSION` 指定 tag |
| 提示 `unsupported OS/architecture` | 目前仅发布 `linux-x86_64` 预编译 CLI；ARM64 或 macOS 请在对应平台从源码构建（`cargo build --release -p neohub-cli`，产物为 `target/release/neohub`） |
| `error: SHA-256 checksum mismatch` | 下载内容损坏或被篡改，建议重试；若使用内部镜像请确认其同步了对应版本的 `SHA256SUMS` |
| `401 Unauthorized` | 检查 `NEOHUB_TOKEN` 是否有效、未过期且具备 `Admin` 权限（`nh_a_*` 或 `NEOHUB_ADMIN_TOKEN`） |
| `404` / `400` 或管理命令失败但 `/healthz` 正常 | `NEOHUB_ENDPOINT` 指向了纯数据面端口：双监听模式下请改为 `admin_listen`（默认 `9090`）；合并监听模式下与管理面同端口 |
| `neohub mcp` 在 Agent 中启动失败 | 确认 Agent 运行环境能读取到 `NEOHUB_ENDPOINT` / `NEOHUB_TOKEN`，且 `command` 指向实际安装路径 |

---

**导航**：[返回文档中心](README.md) · [07 快速入门指南](07-quickstart-and-integrations.md) · [返回项目主页](../README.md)
