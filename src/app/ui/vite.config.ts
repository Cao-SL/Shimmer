import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

// 测试版的界面（ARCH-20261216-02）：设 SHIMMER_REMOTE_DEBUG=1 构建，带上远程调试的界面，输出到 dist-remote/。
// 不设时 __REMOTE_DEBUG__ 是 false，src/remote/ 整个不进界面包（tools/dev/check-release-clean.ps1 核对）
const remoteDebug = process.env.SHIMMER_REMOTE_DEBUG === '1'

// 输出到 dist/，由 src-tauri 编进可执行文件。WebView2 和 WKWebView 都够新，目标写到 Safari 16 为止
export default defineConfig({
  plugins: [react()],
  define: { __REMOTE_DEBUG__: JSON.stringify(remoteDebug) },
  clearScreen: false,
  build: { target: ['chrome120', 'safari16'], outDir: remoteDebug ? 'dist-remote' : 'dist', emptyOutDir: true },
  server: { port: 5173, strictPort: true },
})
