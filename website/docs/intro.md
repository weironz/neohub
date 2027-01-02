---
id: intro
title: NeoHub 简介
sidebar_position: 1
slug: /intro
---

# NeoHub 简介

**NeoHub** 是纯 Rust 编写的高性能开源 AI 模型权重中心与内网分发缓存引擎，兼容 Hugging Face Hub 协议，面向 `vLLM` / `SGLang` / `NVIDIA Dynamo` 大规模 GPU 推理集群的冷启动与多机房分发加速而设计。

## 解决什么问题

当多个 GPU 节点同时拉取数百 GB 级模型权重时，直连公网或简单 HTTP 反代会遇到：

- **公网出口打满、上游限流与 TLS 断流**，冷启动从几十秒恶化到数十分钟；
- **重复回源与重复存储**，同一分片被多个节点各自下载落盘；
- **私有化运维栈沉重**，通常需要拼装 Go/Python 后端 + Node 前端 + Nginx + Redis + 数据库等多个组件。

NeoHub 将「企业级私有模型仓库」与「机房内网线速分发缓存」收敛进**单一纯 Rust 静态二进制**：推理引擎与客户端无需改一行代码，只注入一行 `HF_ENDPOINT` 即可接入。

## 核心能力

| 能力 | 说明 |
|---|---|
| 单二进制交付 | Dioxus 0.7 管理控制台 + Axum 0.8 数据面 + 同步引擎编译为同一可执行文件，运行时零 Python / Node.js / Redis 依赖 |
| CAS 去重 + Singleflight | 权重按 SHA-256 内容寻址去重，并发冷启动合并为单次回源，边拉边发流式穿透 |
| HF 协议兼容 | HTTP / Git LFS / NDJSON Commit / Xet CAS-Bridge 重定向，`hf` CLI、SDK、vLLM、SGLang 无感接入 |
| 双数据库后端 | 原生 SQLite（WAL）与 PostgreSQL 支持，单机开箱即用、集群水平扩展 |
| 治理与安全 | 项目成员 RBAC、细粒度访问令牌、SSH 公钥、操作审计、存储配额 |
| 多机房同步 | Pull / Push 同步策略、远端目录发现、Cron 定时、带宽限速与覆盖控制 |

## 下一步

- [快速开始](./getting-started.md)：启动服务并接入推理节点
- [架构设计](./architecture.md)：了解回源合并与缓存链路
- [集成指南](./integrations.md)：vLLM / SGLang / Dynamo / NeoStor
