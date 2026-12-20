#!/usr/bin/env bash
# 发布门禁 4/4：回归测试 —— 全部自动化测试跑一遍，任何失败都阻止发布。
# 不跑连真实网盘的实测，那需要真实账号。
set -euo pipefail
cd "$(dirname "$0")/../.."

echo "== Rust 回归"
(cd src-tauri && cargo test -p ydisks-core --no-default-features --locked)
echo "== 前端：类型检查 + 回归"
npx tsc --noEmit
npx vitest run --maxWorkers=2
echo "回归测试全部通过"
