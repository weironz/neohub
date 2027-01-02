import type {SidebarsConfig} from '@docusaurus/plugin-content-docs';

const sidebars: SidebarsConfig = {
  docs: [
    'intro',
    'getting-started',
    {
      type: 'category',
      label: '架构与能力',
      items: ['architecture', 'integrations'],
    },
    {
      type: 'category',
      label: '运维参考',
      items: ['cli', 'deployment'],
    },
  ],
};

export default sidebars;
