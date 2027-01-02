# 第三方代码署名（NOTICE）

本目录（`website/`）的 Docusaurus 3.10.2 工程骨架、Tailwind v4 配置、深色主题设计 token 与首页入场动画，
衍生自 [MatrixHub](https://github.com/matrixhub-ai/matrixhub) 的 `website/` 目录（Apache License 2.0），
并针对 NeoHub 更换了品牌配色、文案、页面结构、文档内容与静态资源。

- 原作品版权声明：Copyright 2026 The MatrixHub Authors.
- 原许可全文见本目录 `LICENSE-APACHE`（Apache License, Version 2.0）。
- 修改说明：替换配色变量与动画光晕为 NeoHub 青蓝色系；重写 `docusaurus.config.ts`、`src/pages/index.tsx`、
  `sidebars.ts`、`docs/`、`static/img/`；禁用 blog 插件；新增 `Dockerfile`、`docker-compose.yml`、`nginx.conf`。
- NeoHub 主项目仍采用 MIT License；本目录衍生部分按其原始 Apache-2.0 条款保留署名与许可声明。
