import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

export default defineConfig({
  plugins: [react()],
  // Everything stays in files, because the server's security policy allows nothing inline.
  build: { assetsInlineLimit: 0 },
  worker: { format: 'es' },
  server: { host: '127.0.0.1', proxy: Object.fromEntries(['/api', '/agent'].map((p) => [p, { target: 'http://127.0.0.1:8787', changeOrigin: true }])) },
})
