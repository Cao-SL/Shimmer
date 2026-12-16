import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

// 输出到 dist/，由 src-tauri 编进可执行文件。WebView2 和 WKWebView 都够新，目标写到 Safari 16 为止
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  build: { target: ['chrome120', 'safari16'], outDir: 'dist', emptyOutDir: true },
  server: { port: 5173, strictPort: true },
})
