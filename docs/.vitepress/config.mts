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

    outline: {
      level: [2, 3],
      label: 'On this page',
    },

    search: {
      provider: 'local',
    },

    nav: [
      { text: 'Quickstart', link: '/guide/quickstart' },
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
        text: 'Getting Started',
        collapsed: false,
        items: [
          { text: 'Quickstart', link: '/guide/quickstart' },
          { text: 'Vibecoding with AI', link: '/guide/vibecoding' },
          { text: 'Permissions & Security', link: '/guide/security' },
          { text: 'Troubleshooting & Logs', link: '/guide/troubleshooting' },
        ],
      },
      {
        text: 'JavaScript Script API (v2.1)',
        collapsed: false,
        items: [
          { text: 'Overview & Events', link: '/api/script-api' },
          { text: 'Playback, Queue, Audio & DJ', link: '/api/script-playback-audio' },
          { text: 'Library, UI, Theme & Net', link: '/api/script-library-ui' },
        ],
      },
      {
        text: 'Companion API (HTTP / WS)',
        collapsed: false,
        items: [
          { text: 'Overview & HTTP Endpoints', link: '/api/companion-api' },
          { text: 'WebSocket & Live Events', link: '/api/companion-websocket' },
          { text: 'Command Reference (57)', link: '/api/companion-commands' },
        ],
      },
      {
        text: 'Recipes & Examples',
        collapsed: false,
        items: [
          { text: 'In-App Script Recipes', link: '/recipes/scripts' },
          { text: 'OBS Overlays & Bots', link: '/recipes/obs-and-bots' },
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
      copyright: 'SoundCloud True Shuffle Desktop · v0.2.5',
    },
  },
});
