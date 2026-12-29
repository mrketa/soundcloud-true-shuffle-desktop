import { defineConfig } from 'vitepress';

export default defineConfig({
  title: 'SoundCloud True Shuffle Desktop',
  description: 'Sandboxed Script API, Localhost Companion API & Developer Docs',
  base: '/soundcloud-true-shuffle-desktop/',
  cleanUrls: true,
  appearance: 'dark',
  lastUpdated: true,

  head: [
    ['link', { rel: 'icon', type: 'image/png', href: '/soundcloud-true-shuffle-desktop/logo.png' }],
    ['meta', { name: 'theme-color', content: '#090909' }],
  ],

  themeConfig: {
    logo: '/logo.png',
    siteTitle: 'True Shuffle Docs',

    search: {
      provider: 'local',
    },

    nav: [
      { text: 'Guide', link: '/guide/quickstart' },
      { text: 'Script API', link: '/api/script-api' },
      { text: 'Companion API', link: '/api/companion-api' },
      { text: 'Recipes', link: '/recipes/scripts' },
      {
        text: 'AI Spec',
        items: [
          { text: 'Vibecoding Guide', link: '/guide/vibecoding' },
          { text: 'llms-full.txt', link: '/llms-full.txt', target: '_blank' },
          { text: 'llms.txt', link: '/llms.txt', target: '_blank' },
          { text: 'sc-api.d.ts', link: '/sc-api.d.ts', target: '_blank' },
        ],
      },
    ],

    sidebar: [
      {
        text: 'Guide',
        items: [
          { text: 'Quickstart', link: '/guide/quickstart' },
          { text: 'Vibecoding with AI', link: '/guide/vibecoding' },
          { text: 'Permissions & Security', link: '/guide/security' },
          { text: 'Troubleshooting & Logs', link: '/guide/troubleshooting' },
        ],
      },
      {
        text: 'API Reference',
        items: [
          { text: 'JavaScript Script API', link: '/api/script-api' },
          { text: 'Localhost Companion API', link: '/api/companion-api' },
        ],
      },
      {
        text: 'Recipes',
        items: [
          { text: 'Script Examples', link: '/recipes/scripts' },
          { text: 'OBS Overlay & Bots', link: '/recipes/obs-and-bots' },
        ],
      },
    ],

    socialLinks: [
      { icon: 'github', link: 'https://github.com/mrketa/soundcloud-true-shuffle-desktop' },
    ],

    editLink: {
      pattern: 'https://github.com/mrketa/soundcloud-true-shuffle-desktop/edit/main/docs/:path',
      text: 'Edit this page on GitHub',
    },

    footer: {
      message: 'Released under the MIT License.',
      copyright: 'SoundCloud True Shuffle Desktop · v0.2.0',
    },
  },
});
