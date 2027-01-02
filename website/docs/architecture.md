---
id: architecture
title: 架构设计
sidebar_position: 1
slug: /architecture
---

# 架构设计

## 请求与数据流

```mermaid
flowchart LR
  A[GPU 节点 1..N<br/>vLLM / SGLang / Dynamo] -->|HF_ENDPOINT| B[NeoHub 数据面 Axum 0.8]
  B -->|Singleflight 合并| C{本地 CAS 命中?}
  C -->|是| D[内网线速流式返回]
  C -->|否| E[单次回源上游 HF / 私有云]
  E -->|SHA-256 去重落盘| F[CAS 存储 + SQLite/PG 元数据]
  F --> D
```

1. 所有节点通过标准 HF 协议请求 NeoHub 数据面；
2. `authorize_read` 校验访问令牌、项目成员角色或浏览器会话后放行；
3. 同一文件并发请求被 Singleflight 合并，只向源站发起一次拉取，同时边拉边发流式分发给等待节点；
4. 内容按 SHA-256 写入 CAS，后续请求直接命中本地缓存。

## 协议兼容层

- **Hugging Face HTTP API**：`/api/models`、`/api/datasets`、`/api/.../tree`、`/api/.../resolve`、NDJSON Commit；
- **Git Smart HTTP / Git LFS**：只读 `git-upload-pack` 与 LFS Batch / 内部 HMAC 签名流式对象接口；
- **SSH Git**：可选只读 `git-upload-pack` 白名单服务，使用公钥认证；
- **Xet / CAS-Bridge 重定向**：跨源跳转自动剥离 `Authorization`，防止凭据泄漏给 CDN。

## 存储与调度

- **元数据**：SQLite（WAL + 读写分离连接池）或 PostgreSQL（多副本无状态部署与分布式任务队列）；
- **内容寻址存储**：本地文件系统 / S3 兼容对象存储，支持范围读取与完整性校验；
- **后台任务**：预热、跨站点 Pull/Push 复制、GC、上游健康探测与同步策略定时调度。

详细设计文档见仓库 `docs/02-architecture-and-tech-stack.md`、`docs/03-database-dual-backend.md`、`docs/04-storage-and-hf-protocol.md`。
