# syntax=docker/dockerfile:1
# 构建阶段：Bun 负责依赖安装与 Docusaurus 静态站构建；运行时不需要 Node/Bun。
FROM oven/bun:1.4 AS build
WORKDIR /app

COPY package.json bun.lock ./
RUN bun install --frozen-lockfile

ARG NEOHUB_SITE_URL=https://neohub.example.org
ARG NEOHUB_BASE_URL=/
ENV NEOHUB_SITE_URL=$NEOHUB_SITE_URL
ENV NEOHUB_BASE_URL=$NEOHUB_BASE_URL

COPY . .
RUN bun run build

# 运行阶段：仅 nginx + 静态产物，镜像小、启动快、攻击面窄。
FROM nginx:1.27-alpine
COPY nginx.conf /etc/nginx/conf.d/default.conf
COPY --from=build /app/build /usr/share/nginx/html
EXPOSE 80
HEALTHCHECK --start-period=5s --interval=30s --timeout=3s --retries=3 \
  CMD wget -qO- http://127.0.0.1/healthz || exit 1
