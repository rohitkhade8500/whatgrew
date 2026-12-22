import { defineConfig } from 'vite'

export default defineConfig({
  base: process.env.SITE_BASE || './',
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    sourcemap: false,
    target: 'es2022',
  },
  server: {
    host: '127.0.0.1',
    port: 4173,
    strictPort: false,
  },
  preview: {
    host: '127.0.0.1',
    port: 4174,
    strictPort: false,
  },
})
