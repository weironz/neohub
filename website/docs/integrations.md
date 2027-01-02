---
id: integrations
title: 推理框架与平台集成
sidebar_position: 2
slug: /integrations
---

# 推理框架与平台集成

NeoHub 原生兼容 Hugging Face Hub 协议，推理框架与开发工具只需替换 `HF_ENDPOINT`。

## vLLM / SGLang / NVIDIA Dynamo

```bash
export HF_ENDPOINT="http://neohub.idc.internal:8080"
export HF_TOKEN="nh_a_..."
# 按各框架原有方式启动，无需改动模型 ID 与加载逻辑
```

## hf CLI 与 Python SDK

```bash
export HF_ENDPOINT="http://neohub.idc.internal:8080"
hf download my-org/model-name --local-dir ./model-name
hf upload my-org/model-name ./model-name
```

```python
import os
from huggingface_hub import snapshot_download

os.environ["HF_ENDPOINT"] = "http://neohub.idc.internal:8080"
snapshot_download(repo_id="my-org/model-name")
```

## Git / Git LFS 只读拉取

```bash
git clone http://<user>:<token>@<neohub-host>:8080/<ns>/<repo>
GIT_LFS_SKIP_SMUDGE=1 git clone http://<user>:<token>@<neohub-host>:8080/<ns>/<repo>
```

## 与平台调度系统对接

调度平台（如 NeoStor）可在创建推理 Pod 时动态签发带 TTL 与命名空间限制的短效令牌，并注入 `HF_ENDPOINT` 与 `HF_TOKEN`，**不要把管理员令牌 `NEOHUB_ADMIN_TOKEN` 注入业务容器**。完整示例见仓库 `docs/07-quickstart-and-integrations.md`。
