# NeoHub Agent 协作规范

纯 Rust 高性能开源 AI 模型权重中心与内网分发缓存引擎（Dioxus 0.7 + Axum 0.8 + SQLite/PostgreSQL + OpenDAL）。

1. **Commit / Push**：代码变更在本地验证通过后可及时 `commit` 并推送到 GitHub `main`，无需单独审批。
2. **发版与部署**：**只有用户明确说要发版时才发版**。未获明确指令前，禁止自行修改版本号、打 `v0.0.x` tag 或触发 Release / 线上部署（明确发版时版本号按 `v0.0.x` 递增）。
3. **公开仓库脱敏**：禁止在任何提交的代码、配置或文档中硬编码真实机房标识、公网生产域名、服务器 IP、镜像仓库命名空间或密钥/令牌；一律使用通用示例占位符，生产参数通过 GitHub Actions Secrets 与目标机 `.env` 注入。
