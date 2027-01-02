---
id: architecture
title: Architecture
sidebar_position: 1
slug: /architecture
---

# Architecture

## Request and data flow

```mermaid
flowchart LR
  A[GPU nodes 1..N<br/>vLLM / SGLang / Dynamo] -->|HF_ENDPOINT| B[NeoHub data plane Axum 0.8]
  B -->|Singleflight merge| C{Local CAS hit?}
  C -->|Yes| D[Stream at intranet line rate]
  C -->|No| E[One upstream fetch from HF / private cloud]
  E -->|SHA-256 dedup write| F[CAS storage + SQLite/PG metadata]
  F --> D
```

1. Every node requests the NeoHub data plane using the standard HF protocol;
2. `authorize_read` validates the access token, project member role or browser session before allowing access;
3. Concurrent requests for the same file are merged by Singleflight into a single upstream fetch, streamed to all waiting nodes while downloading;
4. Content is written to CAS keyed by SHA-256, so subsequent requests hit the local cache directly.

## Protocol compatibility layer

- **Hugging Face HTTP API**: `/api/models`, `/api/datasets`, `/api/.../tree`, `/api/.../resolve`, NDJSON Commit;
- **Git Smart HTTP / Git LFS**: read-only `git-upload-pack` plus LFS Batch and internal HMAC-signed streaming object endpoint;
- **SSH Git**: optional read-only `git-upload-pack` service authenticated by public key;
- **Xet / CAS-Bridge redirects**: cross-origin redirects automatically strip `Authorization` to prevent credential leakage to CDNs.

## Storage and scheduling

- **Metadata**: SQLite (WAL + separate read/write connection pools) or PostgreSQL (stateless multi-replica deployment and distributed job queue);
- **Content-addressed storage**: local filesystem or S3-compatible object storage with range reads and integrity verification;
- **Background jobs**: prewarming, cross-site Pull/Push replication, GC, upstream health probes and scheduled sync policies.

For detailed design documents, see `docs/02-architecture-and-tech-stack.md`, `docs/03-database-dual-backend.md` and `docs/04-storage-and-hf-protocol.md` in the repository.
