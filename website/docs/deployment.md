---
id: deployment
title: 部署与运维
sidebar_position: 2
slug: /deployment
---

# 部署与运维

## 部署形态

| 场景 | 推荐配置 |
|---|---|
| 边缘 / 单机 | 单二进制 + SQLite WAL + 本地 NVMe CAS，零外部依赖 |
| 核心 IDC | Docker Compose 或多副本 + PostgreSQL + S3 兼容对象存储 |
| 离线内网 | 离线安装包/镜像 + 本地上游同步策略，无需公网访问 |

环境变量通过目标机 `.env` 注入，典型项：

```bash
NEOHUB_SITE_ID=dc-east
NEOHUB_ADMIN_USERNAME=admin
NEOHUB_ADMIN_PASSWORD=<strong-password>
NEOHUB_ADMIN_TOKEN=<random-token>
NEOHUB_HMAC_SECRET=<random-secret>
```

:::warning
`NEOHUB_HMAC_SECRET` 与 `NEOHUB_ADMIN_TOKEN` 同时参与浏览器会话签名与上游仓库令牌加密。轮换后已有会话会失效，且已加密保存的上游访问令牌需要在「仓库管理」页重新保存。
:::

## 健康检查与监控

```bash
curl -fsS http://127.0.0.1:8080/healthz
curl -fsS -H "Authorization: Bearer ${NEOHUB_ADMIN_TOKEN}" http://127.0.0.1:9090/metrics
```

## 单独部署官网静态站

官网 `website/` 是独立静态站，使用 Bun 构建、nginx 运行，可打成单一 Docker 镜像快速部署：

```bash
cd website
docker compose up -d --build
# 默认映射 8081:80，打开 http://<host>:8081
```

本地开发或自行构建静态文件：

```bash
cd website
bun install --frozen-lockfile
bun run start        # 本地热更新预览
bun run typecheck    # TypeScript 类型检查
bun run build        # 生成 build/ 静态目录
```

可选环境变量：`NEOHUB_WEBSITE_PORT` 覆盖宿主机端口，`NEOHUB_SITE_URL` 与 `NEOHUB_BASE_URL` 覆盖站点 URL 与基础路径（例如 `NEOHUB_SITE_URL=https://hub.your-domain.example docker compose up -d --build`）。
