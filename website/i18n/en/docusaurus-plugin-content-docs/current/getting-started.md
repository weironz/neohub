---
id: getting-started
title: Quick Start
sidebar_position: 2
slug: /getting-started
---

# Quick Start

All example addresses below (such as `http://neohub.idc.internal:8080`) are placeholders — replace them with your actual site address.

## Option A: Docker Compose

Prepare a `.env` file in the NeoHub repository root:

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

The data plane listens on `8080` by default; the admin plane (web console and Admin REST) listens on `9090`.

## Option B: Run the single binary directly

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

For multi-replica production deployments, use `--config /etc/neohub/production.toml` to switch to PostgreSQL and object storage.

## Connect inference nodes

No application code changes are needed — just point clients at NeoHub:

```bash
export HF_ENDPOINT="http://neohub.idc.internal:8080"
export HF_TOKEN="nh_a_..."   # required for private repositories
```

Upload your first model with the `hf` CLI:

```bash
hf upload my-org/demo-model ./local-model-dir
```

## Log in to the admin console

Open `http://<neohub-host>:9090` in a browser and sign in with the admin username/password or `NEOHUB_ADMIN_TOKEN`. The console provides model/dataset browsing, projects and members, upstream registries, remote sync policies, access tokens, audit logs and settings.

For a fuller walkthrough (including NeoStor integration and troubleshooting), see `docs/07-quickstart-and-integrations.md` in the repository.
