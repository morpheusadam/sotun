import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// Dev: the Sotun server runs on 127.0.0.1:8700; /api and /healthz are proxied to it.
export default defineConfig({
  plugins: [react()],
  server: {
    port: 5173,
    proxy: { '/api': 'http://127.0.0.1:8700', '/healthz': 'http://127.0.0.1:8700', '/__dev': 'http://127.0.0.1:8700' },
  },
})
