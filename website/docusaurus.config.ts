import {themes as prismThemes} from 'prism-react-renderer';
import type {Config} from '@docusaurus/types';
import type * as Preset from '@docusaurus/preset-classic';

// 站点地址通过环境变量注入，公开仓库中不硬编码真实生产域名。
const siteUrl = process.env.NEOHUB_SITE_URL ?? 'https://neohub.example.org';
const baseUrl = process.env.NEOHUB_BASE_URL ?? '/';

const config: Config = {
  title: 'NeoHub',
  tagline: '开源 AI 模型权重中心与内网分发缓存引擎',
  favicon: 'img/favicon.svg',

  future: {
    v4: true,
  },

  markdown: {
    mermaid: true,
    hooks: {
        },
  },

  url: siteUrl,
  baseUrl,

  organizationName: 'weironz',
  projectName: 'neohub',

  onBrokenLinks: 'throw',
  onBrokenAnchors: 'throw',

  i18n: {
    defaultLocale: 'zh-CN',
    locales: ['zh-CN', 'en'],
    localeConfigs: {
      'zh-CN': {label: '简体中文', htmlLang: 'zh-CN'},
      en: {label: 'English', htmlLang: 'en'},
    },
  },

  presets: [
    [
      'classic',
      {
        docs: {
          path: './docs',
          routeBasePath: 'docs',
          sidebarPath: './sidebars.ts',
        },
        // 初期只做官网首页 + 文档，不启用博客（后续需要再开启）。
        blog: false,
        theme: {
          customCss: './src/css/custom.css',
        },
      } satisfies Preset.Options,
    ],
  ],

  themes: ['@docusaurus/theme-mermaid'],

  themeConfig: {
    image: 'img/social-card.svg',
    colorMode: {
      defaultMode: 'dark',
      disableSwitch: true,
      respectPrefersColorScheme: false,
    },
    navbar: {
      title: 'NeoHub',
      logo: {
        alt: 'NeoHub Logo',
        src: 'img/neohub-mark.svg',
        style: {height: '32px', width: '32px', borderRadius: '8px'},
      },
      hideOnScroll: false,
      items: [
        {to: '/', label: '首页', position: 'left'},
        {to: '/docs/architecture', label: '架构设计', position: 'left'},
        {to: '/docs/intro', label: '文档', position: 'left'},
        {
          type: 'localeDropdown',
          position: 'right',
        },
        {
          href: 'https://github.com/weironz/neohub',
          label: 'GitHub',
          position: 'right',
          className: 'navbar-github-link',
        },
        {
          to: '/docs/getting-started',
          label: '快速开始',
          position: 'right',
          className: 'navbar-get-started-button',
        },
      ],
    },
    footer: {
      style: 'dark',
      links: [
        {
          title: '文档',
          items: [
            {label: 'NeoHub 简介', to: '/docs/intro'},
            {label: '快速开始', to: '/docs/getting-started'},
            {label: '架构设计', to: '/docs/architecture'},
          ],
        },
        {
          title: '集成',
          items: [
            {label: 'vLLM / SGLang / Dynamo', to: '/docs/integrations'},
            {label: 'CLI 与 MCP', to: '/docs/cli'},
            {label: '部署与运维', to: '/docs/deployment'},
          ],
        },
        {
          title: '社区',
          items: [
            {label: 'GitHub 仓库', href: 'https://github.com/weironz/neohub'},
            {label: '问题反馈', href: 'https://github.com/weironz/neohub/issues'},
          ],
        },
      ],
      copyright: `MIT License · NeoHub · 官网骨架基于 MatrixHub website（Apache-2.0）改造，详见 NOTICE.md`,
    },
    prism: {
      theme: prismThemes.github,
      darkTheme: prismThemes.dracula,
    },
    mermaid: {
      theme: {
        light: 'neutral',
        dark: 'dark',
      },
    },
  } satisfies Preset.ThemeConfig,
};

export default config;
