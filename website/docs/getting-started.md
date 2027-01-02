---
id: getting-started
title: 快速开始
sidebar_position: 2
slug: /getting-started
---

# 快速开始

以下示例地址（如 `http://neohub.idc.internal:8080`）均为占位符，请替换为你的实际站点地址。

## 方式 A：Docker Compose

在 NeoHub 仓库根目录准备 `.env`：

```bash
cat > .env <<'EOF'
NEOHUB_SITE_ID=dc-east
NEOHUB_ADMIN_USERNAME=admin
NEOHUB_ADMIN_PASSWORD=ChangeMe_StrongPass123
NEOHUB_ADMIN_TOKEN=nh_admin_replace_with_random_hex
EOF

docker compose up -d
curl -fsS http://127.0.0.1:8080/healthz
```

数据面默认监听 `8080`，管理面（Web 控制台与 Admin REST）监听 `9090`。

## 方式 B：单二进制直跑

```bash
export NEOHUB_SITE_ID=dc-east
export NEOHUB_ADMIN_USERNAME=admin
export NEOHUB_ADMIN_PASSWORD=ChangeMe_StrongPass123
export NEOHUB_ADMIN_TOKEN=nh_admin_replace_with_random_hex

neohub-server serve \
  --listen 0.0.0.0:8080 \
  --db-url "sqlite:///var/lib/neohub/meta.db?mode=rwc" \
  --storage-fs-root "/var/lib/neohub/cas"
```

生产多副本场景可改用 `--config /etc/neohub/production.toml` 切换 PostgreSQL + 对象存储。

## 接入推理节点

无需修改业务代码，只需指向 NeoHub：

```bash
export HF_ENDPOINT="http://neohub.idc.internal:8080"
export HF_TOKEN="nh_a_..."   # 私有仓库需要访问令牌
```

使用 `hf` CLI 上传第一个模型：

```bash
hf upload my-org/demo-model ./local-model-dir
```

## 登录管理控制台

浏览器打开 `http://<neohub-host>:9090`，使用管理员账号密码或 `NEOHUB_ADMIN_TOKEN` 登录。控制台提供模型库/数据集、项目与成员、仓库管理、远程同步、访问令牌、审计日志与设置菜单。

更完整的示例（含 NeoStor 对接与排障）见仓库中的 `docs/07-quickstart-and-integrations.md`。
