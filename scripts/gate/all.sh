#!/usr/bin/env bash
# 发布门禁：覆盖率 → 冒烟 → 网盘接口模拟 → 回归，任何一步失败即退出。提交前与 CI 都跑这一个。
# 用法：bash scripts/gate/all.sh [--skip-desktop]
set -euo pipefail
cd "$(dirname "$0")/../.."
scripts/gate/coverage.sh
scripts/gate/smoke.sh "$@"
scripts/gate/drive-mock.sh
scripts/gate/regression.sh
echo "发布门禁全部通过"
