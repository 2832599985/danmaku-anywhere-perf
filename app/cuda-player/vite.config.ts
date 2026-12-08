import path from 'node:path'
import react from '@vitejs/plugin-react'
import { defineConfig, type Plugin } from 'vite'

const packages = path.resolve(import.meta.dirname, '../../packages')
const pkg = (p: string) => path.resolve(packages, p)

const resolveTsFromJs = (): Plugin => ({
  name: 'da-resolve-ts-from-js',
  enforce: 'pre',
  async resolveId(source, importer, options) {
    if (!importer || !source.startsWith('.') || !source.endsWith('.js')) {
      return null
    }
    const candidate = `${source.slice(0, -3)}.ts`
    const resolved = await this.resolve(candidate, importer, {
      ...options,
      skipSelf: true,
    })
    return resolved ?? null
  },
})

const port = 3061

export default defineConfig({
  plugins: [resolveTsFromJs(), react({})],
  clearScreen: false,
  resolve: {
    alias: [
      {
        find: '@danmaku-anywhere/danmaku-provider/ddp',
        replacement: pkg('danmaku-provider/src/providers/ddp/index.ts'),
      },
      {
        find: '@danmaku-anywhere/danmaku-provider/bilibili',
        replacement: pkg('danmaku-provider/src/providers/bilibili/index.ts'),
      },
      {
        find: '@danmaku-anywhere/danmaku-provider/tencent',
        replacement: pkg('danmaku-provider/src/providers/tencent/index.ts'),
      },
      {
        find: '@danmaku-anywhere/danmaku-provider/genAi',
        replacement: pkg('danmaku-provider/src/providers/genAi/index.ts'),
      },
      {
        find: '@danmaku-anywhere/danmaku-provider',
        replacement: pkg('danmaku-provider/src/index.ts'),
      },
      {
        find: '@danmaku-anywhere/danmaku-converter',
        replacement: pkg('danmaku-converter/src/index.ts'),
      },
      {
        find: '@danmaku-anywhere/danmaku-engine',
        replacement: pkg('danmaku-engine/src/index.ts'),
      },
      {
        find: '@danmaku-anywhere/media-parser',
        replacement: pkg('media-parser/src/index.ts'),
      },
      {
        find: '@danmaku-anywhere/result',
        replacement: pkg('result/src/index.ts'),
      },
      { find: '@', replacement: path.resolve(import.meta.dirname, 'src') },
    ],
  },
  optimizeDeps: {
    exclude: [
      '@danmaku-anywhere/danmaku-converter',
      '@danmaku-anywhere/danmaku-engine',
      '@danmaku-anywhere/danmaku-provider',
      '@danmaku-anywhere/media-parser',
      '@danmaku-anywhere/result',
    ],
  },
  server: {
    port,
    strictPort: true,
    fs: { allow: [path.resolve(import.meta.dirname, '../..')] },
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    target: 'esnext',
    reportCompressedSize: false,
  },
  envPrefix: ['VITE_', 'TAURI_'],
})
