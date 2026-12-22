import { fileURLToPath, URL } from 'node:url';

import vue from '@vitejs/plugin-vue';
import { defineConfig } from 'vite';

// Two separate builds, one per app, so the kiosk (a Pi 3B+) never loads the
// admin SPA's chunks. `vite build --mode admin` and `--mode kiosk` each write
// to dist/<app>/, which the Rust server embeds and serves at /<app>/.
const APPS = ['admin', 'kiosk'] as const;
type App = (typeof APPS)[number];

export default defineConfig(({ mode }) => {
  const app: App = (APPS as readonly string[]).includes(mode) ? (mode as App) : 'admin';
  return {
    root: fileURLToPath(new URL(`./${app}`, import.meta.url)),
    base: `/${app}/`,
    plugins: [vue()],
    resolve: {
      alias: {
        '@shared': fileURLToPath(new URL('./shared', import.meta.url)),
      },
    },
    server: {
      proxy: {
        '/api': { target: 'http://localhost:5000', ws: true },
        '/images': 'http://localhost:5000',
        '/videos': 'http://localhost:5000',
      },
    },
    build: {
      outDir: fileURLToPath(new URL(`./dist/${app}`, import.meta.url)),
      emptyOutDir: true,
      // Don't ship source to clients.
      sourcemap: false,
    },
  };
});
