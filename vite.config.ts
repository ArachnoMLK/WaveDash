import { resolve } from 'path'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

// The interface, displayed by WebView2 (always a recent Chromium).
export default defineConfig({
  root: 'src/renderer',
  plugins: [react()],
  clearScreen: false,
  server: { port: 5173, strictPort: true },
  resolve: { alias: { '@shared': resolve('src/shared'), '@': resolve('src/renderer/src') } },
  build: { outDir: resolve('out/renderer'), emptyOutDir: true, target: 'esnext' }
})
