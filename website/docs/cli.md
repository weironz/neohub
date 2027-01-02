---
id: cli
title: CLI 与 MCP 集成
sidebar_position: 1
slug: /cli
---

# CLI 与 MCP 集成

NeoHub 提供两个可执行文件：

| 二进制 | 用途 |
|---|---|
| `neohub-server` | 服务端与本机运维：`serve`、`init-admin`、`gc`、`bundle export/import`、`token issue` |
| `neohub` | 客户端命令行工具 |

## 服务端命令

```bash
neohub-server serve --config /etc/neohub/production.toml
neohub-server init-admin
neohub-server gc
neohub-server bundle export --out /path/to/bundle.tar.zst
```

## MCP 服务

NeoHub 在管理面提供 MCP 端点（默认 `http://127.0.0.1:9090/mcp`），可供 AI 助手查询仓库与执行预热、复制等任务：

```json
{
  "mcpServers": {
    "neohub": {
      "command": "neohub",
      "args": ["mcp"],
      "env": {
        "NEOHUB_ENDPOINT": "http://127.0.0.1:9090",
        "NEOHUB_ADMIN_TOKEN": "nh_admin_replace_with_random_hex"
      }
    }
  }
}
```

CLI 安装方式与更多用法见仓库 `docs/08-cli-installation-and-usage.md`。
