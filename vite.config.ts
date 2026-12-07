/// <reference types="vitest/config" />
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import { fileURLToPath } from 'node:url';
import pkg from './package.json' with { type: 'json' };

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  define: { __APP_VERSION__: JSON.stringify(pkg.version) },
  server: {
    port: 5178,
    strictPort: true,
  },
  envPrefix: ['VITE_', 'TAURI_'],
  build: {
    target: 'es2022',
    minify: 'esbuild',
  },
  test: {
    globals: true,
    environment: 'jsdom',
    // 用绝对路径：作为下游项目的子模块运行时，相对路径会被解析到上层项目的同名文件。
    setupFiles: [fileURLToPath(new URL('./src/test/setup.ts', import.meta.url))],
    include: ['src/**/*.{test,spec}.{ts,tsx}'],
    coverage: {
      provider: 'v8',
      // 按语法树把覆盖数据映射回源码：默认映射会把未映射的编译产物算到第 1 行，且会漏掉真实未执行的回调。
      experimentalAstAwareRemapping: true,
      reporter: ['text-summary', 'json', 'html', 'lcov'],
      // 逻辑层：接口桥接、数据整理与本地保存（lib/、hooks/、AppContext）。界面组件不计入。
      include: ['src/**/*.ts', 'src/AppContext.tsx'],
      exclude: [
        'src/**/*.d.ts',
        'src/**/*.{test,spec}.{ts,tsx}',
        'src/**/__tests__/**',
        'src/test/**',
        // 纯类型声明文件（无运行时代码，v8 会误报 0%）
        'src/types.ts',
        'src/lib/types.ts',
      ],
      all: true,
      // 发布门禁：逻辑层行、语句、函数 100%，分支 95%；界面组件不计入。
      thresholds: {
        statements: 100,
        branches: 95,
        functions: 100,
        lines: 100,
      },
    },
  },
});
