import React, {useState} from 'react';
import Layout from '@theme/Layout';
import Link from '@docusaurus/Link';
import Translate, {translate} from '@docusaurus/Translate';
import {
  Zap,
  ShieldCheck,
  Database,
  Network,
  Lock,
  GitBranch,
  ArrowRight,
  Terminal,
  Copy,
  Check,
  Layers,
  Server,
} from 'lucide-react';

/**
 * 区块入场动画：纯 CSS 自动完成，不依赖 IntersectionObserver 与滚动。
 * 这样 SSR、整页截图、打印、锚点跳转与无 JS 环境都能看到完整内容；
 * 尊重系统「减少动态效果」偏好。
 */
function Reveal({
  children,
  className = '',
  delay = 0,
}: {
  children: React.ReactNode;
  className?: string;
  delay?: number;
}) {
  return (
    <div className={`reveal-in ${className}`} style={{animationDelay: `${delay}ms`}}>
      {children}
    </div>
  );
}

const QUICKSTART_CMD = [
  translate({
    id: 'homepage.quickstart.line1',
    message: '# 1) 单二进制启动（内置 SQLite WAL + 本地 CAS，零外部依赖）',
  }),
  'neohub-server serve \\',
  '  --listen 0.0.0.0:8080 \\',
  '  --db-url "sqlite:///var/lib/neohub/meta.db?mode=rwc" \\',
  '  --storage-fs-root "/var/lib/neohub/cas"',
  '',
  translate({
    id: 'homepage.quickstart.line2',
    message: '# 2) 推理节点零改造接入（示例地址）',
  }),
  'export HF_ENDPOINT="http://neohub.idc.internal:8080"',
].join('\n');

const HIGHLIGHTS = [
  {
    value: '100% Pure Rust',
    label: translate({
      id: 'homepage.highlight.pureRust',
      message: '单一静态二进制，无 GC 抖动',
    }),
  },
  {
    value: translate({
      id: 'homepage.highlight.noDepsValue',
      message: '零 Node / Redis',
    }),
    label: translate({
      id: 'homepage.highlight.noDeps',
      message: '运行时只需二进制 + 存储卷',
    }),
  },
  {
    value: '10G–100G',
    label: translate({
      id: 'homepage.highlight.bandwidth',
      message: '面向机房内网线速分发设计',
    }),
  },
  {
    value: 'SQLite / PG',
    label: translate({
      id: 'homepage.highlight.databases',
      message: '单机开箱即用，多副本平滑扩展',
    }),
  },
];

const FEATURES = [
  {
    icon: <Server className="w-6 h-6" />,
    title: translate({
      id: 'homepage.feature.singleBinary.title',
      message: '单二进制前后端一体交付',
    }),
    desc: translate({
      id: 'homepage.feature.singleBinary.desc',
      message:
        'Dioxus 0.7 Fullstack 管理控制台、Axum 0.8 HF 协议数据面与同步引擎编译进同一可执行文件，边缘一体机与核心 IDC 使用同一套交付物。',
    }),
  },
  {
    icon: <Layers className="w-6 h-6" />,
    title: translate({
      id: 'homepage.feature.cas.title',
      message: 'CAS 去重 + Singleflight 穿透',
    }),
    desc: translate({
      id: 'homepage.feature.cas.desc',
      message:
        '相同权重分片按内容寻址只存一份；多节点并发冷启动时合并为单次回源，边拉边发流式穿透，避免带宽放大与上游限流。',
    }),
  },
  {
    icon: <GitBranch className="w-6 h-6" />,
    title: translate({
      id: 'homepage.feature.hfProtocol.title',
      message: 'HF 协议无感兼容',
    }),
    desc: translate({
      id: 'homepage.feature.hfProtocol.desc',
      message:
        '原生兼容 Hugging Face Hub HTTP / Git LFS / NDJSON Commit 与 Xet CAS-Bridge 重定向，vLLM、SGLang、Dynamo 与 hf CLI 只需改一行 HF_ENDPOINT。',
    }),
  },
  {
    icon: <ShieldCheck className="w-6 h-6" />,
    title: translate({
      id: 'homepage.feature.rbac.title',
      message: 'RBAC、审计与配额',
    }),
    desc: translate({
      id: 'homepage.feature.rbac.desc',
      message:
        '项目成员角色、细粒度访问令牌、SSH 公钥、操作审计与存储配额全部内置，私有微调权重也能安全托管在机房内部。',
    }),
  },
  {
    icon: <Network className="w-6 h-6" />,
    title: translate({
      id: 'homepage.feature.sync.title',
      message: '多机房远程同步策略',
    }),
    desc: translate({
      id: 'homepage.feature.sync.desc',
      message:
        'Pull / Push 同步规则支持 glob 目录发现、Cron 定时调度、带宽限速、覆盖控制与目标项目重命名，打通跨机房分发链路。',
    }),
  },
  {
    icon: <Database className="w-6 h-6" />,
    title: translate({
      id: 'homepage.feature.databases.title',
      message: 'SQLite + PostgreSQL 双后端',
    }),
    desc: translate({
      id: 'homepage.feature.databases.desc',
      message:
        '原生双引擎抽象而非受限的通用层：边缘单机用 SQLite WAL 零运维，生产集群切 PostgreSQL 支撑多副本无状态水平扩展。',
    }),
  },
];

const ARCH_STEPS = [
  {
    num: '01',
    title: translate({
      id: 'homepage.arch.step1.title',
      message: 'GPU 节点并发拉取',
    }),
    desc: translate({
      id: 'homepage.arch.step1.desc',
      message: '16–64 台节点注入同一个 HF_ENDPOINT，无需修改推理镜像或业务代码。',
    }),
    icon: <Zap className="w-5 h-5" />,
  },
  {
    num: '02',
    title: translate({
      id: 'homepage.arch.step2.title',
      message: 'NeoHub 合并回源',
    }),
    desc: translate({
      id: 'homepage.arch.step2.desc',
      message: 'Singleflight 将同一文件的并发请求合并为一次上游拉取，CAS 按 SHA-256 去重落盘。',
    }),
    icon: <Layers className="w-5 h-5" />,
  },
  {
    num: '03',
    title: translate({
      id: 'homepage.arch.step3.title',
      message: '内网线速边拉边发',
    }),
    desc: translate({
      id: 'homepage.arch.step3.desc',
      message: '已有分片直接命中本地 CAS，新分片流式分发给所有等待节点，冷启动不再打满公网出口。',
    }),
    icon: <Network className="w-5 h-5" />,
  },
];

export default function Home(): React.ReactElement {
  const [copied, setCopied] = useState(false);

  const copyCommand = async () => {
    try {
      await navigator.clipboard.writeText(QUICKSTART_CMD);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 2000);
    } catch {
      setCopied(false);
    }
  };

  return (
    <Layout
      title={translate({
        id: 'homepage.meta.title',
        message: 'NeoHub — 开源 AI 模型权重中心与内网分发缓存引擎',
      })}
      description={translate({
        id: 'homepage.meta.description',
        message:
          '纯 Rust 编写的高性能开源 AI 模型权重中心与内网分发缓存引擎：单二进制交付、HF 协议无感兼容、CAS 去重与 Singleflight 流式穿透。',
      })}
    >
      <main className="homepage-content">
        {/* Hero */}
        <section className="relative overflow-hidden pt-20 pb-16 sm:pt-28 sm:pb-24">
          <div
            aria-hidden="true"
            className="pointer-events-none absolute left-1/2 top-0 -z-10 h-[560px] w-[900px] -translate-x-1/2 rounded-full opacity-25 blur-[130px]"
            style={{background: 'radial-gradient(circle, #38bdf8 0%, transparent 70%)'}}
          />
          <div className="mx-auto max-w-6xl px-6 text-center">
            <div className="mb-6 inline-flex items-center gap-2 rounded-full border border-sky-400/30 bg-sky-400/10 px-4 py-1.5 text-sm font-medium text-sky-300">
              <Zap className="h-4 w-4" aria-hidden="true" />
              <Translate id="homepage.hero.badge">
                100% Pure Rust · 单二进制交付 · MIT 开源
              </Translate>
            </div>
            <h1 className="mx-auto max-w-4xl text-4xl font-extrabold leading-tight tracking-tight text-white sm:text-6xl">
              <Translate id="homepage.hero.title1">开源 AI 模型权重中心</Translate>
              <span className="mt-2 block bg-gradient-to-r from-sky-300 to-cyan-400 bg-clip-text text-transparent">
                <Translate id="homepage.hero.title2">与内网分发缓存引擎</Translate>
              </span>
            </h1>
            <p className="mx-auto mt-6 max-w-2xl text-base leading-relaxed text-slate-400 sm:text-lg">
              <Translate id="homepage.hero.lead1">专为</Translate>{' '}
              <code className="rounded bg-slate-800 px-1.5 py-0.5 text-sky-300">vLLM</code> /
              <code className="ml-1 rounded bg-slate-800 px-1.5 py-0.5 text-sky-300">SGLang</code> /
              <code className="ml-1 rounded bg-slate-800 px-1.5 py-0.5 text-sky-300">NVIDIA Dynamo</code>{' '}
              <Translate id="homepage.hero.lead2">大规模 GPU 推理集群设计。一行</Translate>{' '}
              <code className="rounded bg-slate-800 px-1.5 py-0.5 text-sky-300">HF_ENDPOINT</code>{' '}
              <Translate id="homepage.hero.lead3">无感接入，一次回源，全集群共享内网线速分发。</Translate>
            </p>

            <div className="mt-8 flex flex-col items-center justify-center gap-3 sm:flex-row">
              <Link className="button button--primary button--lg px-8" to="/docs/getting-started">
                <Translate id="homepage.hero.ctaPrimary">快速开始</Translate>{' '}
                <ArrowRight className="ml-2 inline h-4 w-4" aria-hidden="true" />
              </Link>
              <Link
                className="button button--secondary button--lg px-8"
                href="https://github.com/weironz/neohub"
              >
                <GitBranch className="mr-2 inline h-4 w-4" aria-hidden="true" />
                <Translate id="homepage.hero.ctaSecondary">GitHub 源码</Translate>
              </Link>
            </div>

            {/* 可复制启动命令 */}
            <div className="mx-auto mt-12 max-w-3xl overflow-hidden rounded-2xl border border-slate-800 bg-[#161b22] text-left shadow-2xl">
              <div className="flex items-center justify-between border-b border-slate-800 px-4 py-3">
                <span className="flex items-center gap-2 text-xs font-medium text-slate-400">
                  <Terminal className="h-4 w-4 text-sky-400" aria-hidden="true" />
                  <Translate id="homepage.quickstart.title">两分钟启动并接入</Translate>
                </span>
                <button
                  type="button"
                  onClick={copyCommand}
                  aria-label={translate({
                    id: 'homepage.quickstart.copyAria',
                    message: '复制快速开始命令',
                  })}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700 px-3 py-1 text-xs text-slate-300 transition-colors hover:border-sky-400/60 hover:text-sky-300 focus:outline-none focus:ring-2 focus:ring-sky-400"
                >
                  {copied ? <Check className="h-3.5 w-3.5" /> : <Copy className="h-3.5 w-3.5" />}
                  {copied ? (
                    <Translate id="homepage.quickstart.copied">已复制</Translate>
                  ) : (
                    <Translate id="homepage.quickstart.copy">复制</Translate>
                  )}
                </button>
              </div>
              <pre className="overflow-x-auto p-5 text-xs leading-relaxed text-slate-300 sm:text-sm">
                <code>{QUICKSTART_CMD}</code>
              </pre>
            </div>
          </div>
        </section>

        {/* 核心指标 */}
        <section className="border-y border-slate-800/80 bg-[#10151c]/70 py-10">
          <div className="mx-auto grid max-w-6xl grid-cols-2 gap-6 px-6 md:grid-cols-4">
            {HIGHLIGHTS.map((item) => (
              <div key={item.value} className="text-center">
                <div className="text-xl font-bold text-sky-300 sm:text-2xl">{item.value}</div>
                <div className="mt-1 text-xs text-slate-400 sm:text-sm">{item.label}</div>
              </div>
            ))}
          </div>
        </section>

        {/* 核心特性 */}
        <section id="features" className="py-20 sm:py-28">
          <div className="mx-auto max-w-6xl px-6">
            <Reveal className="text-center">
              <h2 className="text-3xl font-bold text-white sm:text-4xl">
                <Translate id="homepage.features.title">为大规模 GPU 推理集群而设计</Translate>
              </h2>
              <p className="mx-auto mt-4 max-w-2xl text-slate-400">
                <Translate id="homepage.features.subtitle">
                  收敛「私有模型仓库」与「机房内网线速缓存」进单一纯 Rust 二进制，去掉繁琐的中间件拼装。
                </Translate>
              </p>
            </Reveal>
            <div className="mt-12 grid gap-6 sm:grid-cols-2 lg:grid-cols-3">
              {FEATURES.map((f, idx) => (
                <Reveal key={f.title} delay={idx * 80}>
                  <article className="hover-lift h-full rounded-xl border border-slate-800 bg-[#161b22] p-6 transition-all duration-300 hover:border-sky-400/50">
                    <div className="mb-4 flex h-12 w-12 items-center justify-center rounded-lg bg-slate-800 text-sky-400">
                      {f.icon}
                    </div>
                    <h3 className="mb-2 text-lg font-bold text-white">{f.title}</h3>
                    <p className="text-sm leading-relaxed text-slate-400">{f.desc}</p>
                  </article>
                </Reveal>
              ))}
            </div>
          </div>
        </section>

        {/* 架构与数据流 */}
        <section id="architecture" className="border-t border-slate-800/80 bg-[#10151c]/70 py-20 sm:py-28">
          <div className="mx-auto max-w-6xl px-6">
            <Reveal className="text-center">
              <h2 className="text-3xl font-bold text-white sm:text-4xl">
                <Translate id="homepage.arch.title">一次回源，全集群共享</Translate>
              </h2>
              <p className="mx-auto mt-4 max-w-2xl text-slate-400">
                <Translate id="homepage.arch.subtitle">
                  同一模型分片在数百 GB 并发冷启动下只从公网拉取一次，其余节点直接由本地 CAS 与内网流式分发满足。
                </Translate>
              </p>
            </Reveal>
            <div className="mt-12 grid gap-6 md:grid-cols-3">
              {ARCH_STEPS.map((step, idx) => (
                <Reveal key={step.num} delay={idx * 120}>
                  <div className="relative h-full rounded-xl border border-slate-800 bg-[#161b22] p-6">
                    <div className="mb-4 flex items-center justify-between">
                      <span className="flex h-10 w-10 items-center justify-center rounded-full bg-sky-400/15 text-sky-300">
                        {step.icon}
                      </span>
                      <span className="text-2xl font-bold text-slate-700">{step.num}</span>
                    </div>
                    <h3 className="mb-2 text-lg font-bold text-white">{step.title}</h3>
                    <p className="text-sm leading-relaxed text-slate-400">{step.desc}</p>
                  </div>
                </Reveal>
              ))}
            </div>
            <Reveal delay={200}>
              <div className="mt-8 flex items-start gap-3 rounded-xl border border-sky-400/20 bg-sky-400/5 p-5">
                <Lock className="mt-0.5 h-5 w-5 flex-shrink-0 text-sky-400" aria-hidden="true" />
                <p className="text-sm leading-relaxed text-slate-300">
                  <Translate id="homepage.arch.note1">客户端零改造：推理引擎、</Translate>{' '}
                  <code>hf</code>{' '}
                  <Translate id="homepage.arch.note2">CLI 与 Git LFS 均使用标准 Hugging Face 协议；</Translate>
                  <br />
                  <Translate id="homepage.arch.note3">
                    私有仓库通过项目角色与访问令牌控制，数据面与浏览器会话鉴权无缝衔接。
                  </Translate>
                </p>
              </div>
            </Reveal>
          </div>
        </section>

        {/* CTA */}
        <section className="py-20 sm:py-28">
          <div className="mx-auto max-w-4xl px-6 text-center">
            <Reveal>
              <h2 className="text-3xl font-bold text-white sm:text-4xl">
                <Translate id="homepage.cta.title">
                  把权重分发从「分钟级等待」变成「内网线速」
                </Translate>
              </h2>
              <p className="mx-auto mt-4 max-w-xl text-slate-400">
                <Translate id="homepage.cta.subtitle">
                  只需一台带 NVMe 的节点与一条 HF_ENDPOINT，即可开始体验。
                </Translate>
              </p>
              <div className="mt-8 flex flex-col items-center justify-center gap-3 sm:flex-row">
                <Link className="button button--primary button--lg px-8" to="/docs/getting-started">
                  <Translate id="homepage.cta.primary">阅读快速开始</Translate>{' '}
                  <ArrowRight className="ml-2 inline h-4 w-4" aria-hidden="true" />
                </Link>
                <Link className="button button--secondary button--lg px-8" to="/docs/architecture">
                  <Translate id="homepage.cta.secondary">了解架构设计</Translate>
                </Link>
              </div>
            </Reveal>
          </div>
        </section>
      </main>
    </Layout>
  );
}
