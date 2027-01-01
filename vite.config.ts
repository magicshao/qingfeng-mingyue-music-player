import { readFileSync } from 'node:fs'
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import { fileURLToPath, URL } from 'node:url'

// 版本号以 Cargo.toml 为单一源，构建时读出来注进前端；日期取本次构建当天（本地时区）
const cargoToml = readFileSync(
  fileURLToPath(new URL('./src-tauri/Cargo.toml', import.meta.url)),
  'utf8',
)
const appVersion = /^version\s*=\s*"([^"]+)"/m.exec(cargoToml)?.[1] ?? '0.1.0'
const now = new Date()
const appDate = [
  now.getFullYear(),
  String(now.getMonth() + 1).padStart(2, '0'),
  String(now.getDate()).padStart(2, '0'),
].join('-')

export default defineConfig({
  define: {
    __APP_VERSION__: JSON.stringify(appVersion),
    __APP_DATE__: JSON.stringify(appDate),
  },
  plugins: [vue()],
  resolve: {
    alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) },
  },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ['**/src-tauri/**'] },
  },
})
