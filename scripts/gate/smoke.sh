#!/usr/bin/env bash
# 发布门禁 2/4：冒烟测试 —— 打开全部页面、构建前端、编译检查桌面壳。
# Linux 上没有桌面界面依赖时传 --skip-desktop。
set -euo pipefail
cd "$(dirname "$0")/../.."

echo "== 冒烟 1/3：界面全部页面"
npx vitest run src/__tests__/smoke
echo "== 冒烟 2/3：前端构建"
npm run build
if [ "${1:-}" != "--skip-desktop" ]; then
  echo "== 冒烟 3/3：桌面壳编译"
  (cd src-tauri && cargo check --workspace --locked)
fi
echo "冒烟测试全部通过"
