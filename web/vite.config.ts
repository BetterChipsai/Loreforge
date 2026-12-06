import path from 'node:path'

import tailwindcss from '@tailwindcss/vite'
import { tanstackRouter } from '@tanstack/router-plugin/vite'
import react from '@vitejs/plugin-react'
import type { Plugin } from 'vite'
import { defineConfig } from 'vitest/config'

import brand from '../brand.json' with { type: 'json' }

/**
 * Optional modules compiled into this build: `LOREFORGE_FEATURES`, comma or space separated, like
 * the server's cargo features. Without `rag`, `@rag-module` is the inert stand-in, so no code of the
 * Sourcebooks module reaches the bundle.
 */
const features = new Set((process.env.LOREFORGE_FEATURES ?? '').split(/[\s,]+/).filter(Boolean))
const ragModule = features.has('rag') ? './src/modules/rag/index.tsx' : './src/modules/rag/disabled.tsx'

/** Injects the product name from brand.json (the single place it is defined) into index.html. */
function brandPlugin(): Plugin {
  return {
    name: 'loreforge-brand',
    transformIndexHtml: (html) => html.replaceAll('__PRODUCT_NAME__', brand.productName),
  }
}

export default defineConfig({
  // The router plugin must come before the React plugin.
  plugins: [
    tanstackRouter({ target: 'react', autoCodeSplitting: true }),
    react(),
    tailwindcss(),
    brandPlugin(),
  ],
  resolve: {
    alias: {
      '@rag-module': path.resolve(import.meta.dirname, ragModule),
      '@': path.resolve(import.meta.dirname, './src'),
    },
  },
  build: {
    // Never inline assets as data: URIs; the CSP only allows same-origin images and fonts.
    assetsInlineLimit: 0,
  },
  server: {
    port: 5173,
    strictPort: true,
    // `/oauth/authorize` stays in the SPA (the consent screen); the rest of OAuth and /mcp is the server's.
    proxy: Object.fromEntries(
      ['/api', '/oauth/token', '/oauth/register', '/oauth/revoke', '/.well-known', '/mcp'].map((path) => [
        path,
        { target: 'http://localhost:8080' },
      ]),
    ),
  },
  test: {
    environment: 'jsdom',
    setupFiles: ['./src/test/setup.ts'],
    include: ['src/**/*.test.{ts,tsx}'],
  },
})
