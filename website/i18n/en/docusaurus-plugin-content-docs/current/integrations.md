---
id: integrations
title: Inference Frameworks & Platform Integrations
sidebar_position: 2
slug: /integrations
---

# Inference Frameworks & Platform Integrations

NeoHub natively speaks the Hugging Face Hub protocol; inference frameworks and developer tools only need `HF_ENDPOINT` changed.

## vLLM / SGLang / NVIDIA Dynamo

```bash
export HF_ENDPOINT="http://neohub.idc.internal:8080"
export HF_TOKEN="nh_a_..."
# Start each framework as usual; model IDs and loading logic stay unchanged
```

## hf CLI and Python SDK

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

## Read-only Git / Git LFS pulls

```bash
git clone http://<user>:<token>@<neohub-host>:8080/<ns>/<repo>
GIT_LFS_SKIP_SMUDGE=1 git clone http://<user>:<token>@<neohub-host>:8080/<ns>/<repo>
```

## Integrating with a scheduling platform

A scheduler (such as NeoStor) can dynamically issue short-lived tokens scoped by TTL and namespace when creating inference pods, then inject `HF_ENDPOINT` and `HF_TOKEN`. **Never inject the admin token `NEOHUB_ADMIN_TOKEN` into workload containers.** See `docs/07-quickstart-and-integrations.md` in the repository for a complete example.
