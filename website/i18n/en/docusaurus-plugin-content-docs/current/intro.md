---
id: intro
title: About NeoHub
sidebar_position: 1
slug: /intro
---

# About NeoHub

**NeoHub** is a high-performance, pure-Rust open-source AI model weight hub and intranet distribution cache. It speaks the Hugging Face Hub protocol and is built to accelerate cold starts and multi-site distribution for `vLLM` / `SGLang` / `NVIDIA Dynamo` GPU inference clusters.

## What problem it solves

When many GPU nodes pull hundreds of gigabytes of model weights at once, direct public internet access or a plain HTTP reverse proxy runs into:

- **Saturated public egress, upstream rate limiting and TLS disconnects**, turning tens of seconds of cold start into tens of minutes;
- **Repeated upstream fetches and duplicated storage**, where every node downloads the same shards independently;
- **A heavy self-hosted stack**, typically assembled from Go/Python backends, a Node frontend, Nginx, Redis and a database.

NeoHub converges an **enterprise private model registry** and a **line-rate intranet distribution cache** into a **single pure-Rust static binary**: inference engines and clients need no code changes, only a single `HF_ENDPOINT` line to onboard.

## Core capabilities

| Capability | Description |
|---|---|
| Single-binary delivery | Dioxus 0.7 admin console + Axum 0.8 data plane + sync engine compiled into one executable; zero Python / Node.js / Redis runtime dependencies |
| CAS deduplication + Singleflight | Weights are content-addressed by SHA-256; concurrent cold starts collapse into one upstream fetch with streaming passthrough |
| HF protocol compatibility | HTTP / Git LFS / NDJSON Commit / Xet CAS-Bridge redirects; `hf` CLI, SDKs, vLLM and SGLang onboard seamlessly |
| Dual database backends | Native SQLite (WAL) and PostgreSQL support: zero-ops standalone or horizontally scaled cluster |
| Governance and security | Project member RBAC, fine-grained access tokens, SSH public keys, operation audit and storage quotas |
| Multi-site replication | Pull / Push sync policies, remote catalog discovery, Cron scheduling, bandwidth throttling and overwrite control |

## Next steps

- [Quick Start](./getting-started.md): start the service and connect inference nodes
- [Architecture](./architecture.md): learn how upstream fetches are collapsed and cached
- [Integrations](./integrations.md): vLLM / SGLang / Dynamo / NeoStor
