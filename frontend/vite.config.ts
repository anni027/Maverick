import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';

// KaTeX ships .woff2 + .woff + .ttf for every face (~100 files, 2.3 MB). Every
// WebView this app targets reads WOFF2, so the legacy twins are dropped at
// emit time and their `src:` entries stripped from the emitted CSS. Done here
// (not by deleting node_modules files) so a fresh `npm install` keeps working.
function katexWoff2Only(): Plugin {
  return {
    name: 'maverick-katex-woff2-only',
    enforce: 'post',
    generateBundle(_options, bundle) {
      for (const [fileName, item] of Object.entries(bundle)) {
        if (item.type === 'asset' && /KaTeX_.*\.(woff|ttf)$/.test(fileName)) {
          delete bundle[fileName];
          continue;
        }
        if (item.type === 'asset' && fileName.endsWith('.css')) {
          const css =
            typeof item.source === 'string' ? item.source : new TextDecoder().decode(item.source);
          item.source = css
            .replace(/,\s*url\([^)]*\.woff\)\s*format\(["']woff["']\)/g, '')
            .replace(/,\s*url\([^)]*\.ttf\)\s*format\(["']truetype["']\)/g, '');
        }
      }
    },
  };
}

// https://vitejs.dev/config/
export default defineConfig({
  plugins: [react(), katexWoff2Only()],
  clearScreen: false,
  server: {
    // Bind IPv4 loopback explicitly: the default `localhost` can resolve to
    // IPv6 ::1 only, while the Tauri CLI polls 127.0.0.1 and waits forever.
    host: '127.0.0.1',
    port: 1420,
    strictPort: true,
  },
  envPrefix: ['VITE_', 'TAURI_'],
  build: {
    target: process.env.TAURI_PLATFORM === 'windows' ? 'chrome105' : 'safari13',
    minify: !process.env.TAURI_DEBUG ? 'esbuild' : false,
    sourcemap: !!process.env.TAURI_DEBUG,
    rollupOptions: {
      output: {
        // Long-lived chunks: an app-code edit must not invalidate the vendor
        // bytes the WebView already has cached.
        manualChunks(id) {
          if (!id.includes('node_modules')) return undefined;
          if (id.includes('/katex/')) return 'katex';
          if (id.includes('/motion/') || id.includes('/framer-motion/')) return 'motion';
          if (id.includes('/@hugeicons/')) return 'icons';
          if (id.includes('/@tauri-apps/')) return 'tauri';
          if (
            id.includes('/node_modules/react/') ||
            id.includes('/node_modules/react-dom/') ||
            id.includes('/node_modules/scheduler/')
          ) {
            return 'react';
          }
          // Everything else follows its importer: a dependency of a lazy panel
          // (react-email, marked, prismjs …) must stay in that lazy chunk, so
          // it must not be pinned into a shared vendor chunk here.
          return undefined;
        },
      },
    },
  },
});
