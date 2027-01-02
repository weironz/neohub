---
id: cli
title: CLI & MCP Integration
sidebar_position: 1
slug: /cli
---

# CLI & MCP Integration

NeoHub ships two executables:

| Binary | Purpose |
|---|---|
| `neohub-server` | Server and local operations: `serve`, `init-admin`, `gc`, `bundle export/import`, `token issue` |
| `neohub` | Client command-line tool |

## Server commands

```bash
neohub-server serve --config /etc/neohub/production.toml
neohub-server init-admin
neohub-server gc
neohub-server bundle export --out /path/to/bundle.tar.zst
```

## MCP server

NeoHub exposes an MCP endpoint on the admin plane (default `http://127.0.0.1:9090/mcp`), letting AI assistants query repositories and trigger prewarming or replication tasks:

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

For CLI installation and additional usage, see `docs/08-cli-installation-and-usage.md` in the repository.
