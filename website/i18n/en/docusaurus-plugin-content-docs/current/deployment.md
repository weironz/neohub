---
id: deployment
title: Deployment & Operations
sidebar_position: 2
slug: /deployment
---

# Deployment & Operations

## Deployment profiles

| Scenario | Recommended setup |
|---|---|
| Edge / single node | Single binary + SQLite WAL + local NVMe CAS, zero external dependencies |
| Core IDC | Docker Compose or multi-replica + PostgreSQL + S3-compatible object storage |
| Air-gapped intranet | Offline package/image + local upstream sync policies, no public internet access |

Environment variables are injected via the target host's `.env`. Typical keys:

```bash
NEOHUB_SITE_ID=dc-east
NEOHUB_ADMIN_USERNAME=admin
NEOHUB_ADMIN_PASSWORD=<strong-password>
NEOHUB_ADMIN_TOKEN=<random-token>
NEOHUB_HMAC_SECRET=<random-secret>
```

:::warning
`NEOHUB_HMAC_SECRET` and `NEOHUB_ADMIN_TOKEN` both participate in browser session signing and upstream registry token encryption. Rotating them invalidates existing sessions, and encrypted upstream access tokens must be saved again on the Registries page.
:::

## Health checks and monitoring

```bash
curl -fsS http://127.0.0.1:8080/healthz
curl -fsS -H "Authorization: Bearer ${NEOHUB_ADMIN_TOKEN}" http://127.0.0.1:9090/metrics
```

## Deploying the website as a standalone static site

The `website/` directory is an independent static site, built with Bun and served by nginx. It ships as a single Docker image for fast deployment:

```bash
cd website
docker compose up -d --build
# Maps 8081:80 by default; open http://<host>:8081
```

For local development or building static files manually:

```bash
cd website
bun install --frozen-lockfile
bun run start        # local hot-reload preview
bun run typecheck    # TypeScript type check
bun run build        # generate the build/ static directory
```

Optional variables: `NEOHUB_WEBSITE_PORT` overrides the host port; `NEOHUB_SITE_URL` and `NEOHUB_BASE_URL` override the site URL and base path (for example `NEOHUB_SITE_URL=https://hub.your-domain.example docker compose up -d --build`).
