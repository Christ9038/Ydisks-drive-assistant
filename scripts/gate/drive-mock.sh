#!/usr/bin/env bash
# 发布门禁 3/4：网盘接口模拟测试。
#
# 夸克、百度、迅雷与 Ydisks 后台全部由本机模拟服务（ydisks_core::http::mock::MockServer）扮演，
# 走真实的请求构造、签名、分页、轮询与错误解析代码，不访问任何真实平台。
# 这些用例也包含在回归里；这里单独跑一遍，并按平台汇总，方便发版前确认每个网盘都测到了。
#
# 用法：bash scripts/gate/drive-mock.sh
set -euo pipefail
cd "$(dirname "$0")/../.."

log="$(mktemp)"
trap 'rm -f "$log"' EXIT

# 模块名含 mock 的全部用例（providers/mock_tests、xunlei/mock_tests、xunlei/login_mock_tests、
# engine/ports_mock_tests、mock_flow_tests、platform_mock_tests），加上边界测试 edge_tests 与故障注入 fault_tests。
(cd src-tauri && cargo test -p ydisks-core --no-default-features --locked -- mock edge_tests fault_tests) 2>&1 | tee "$log"

passed=$(grep -cE '^test .* \.\.\. ok$' "$log" || true)
failed=$(grep -cE '^test .* \.\.\. FAILED$' "$log" || true)
count() { grep -E '^test .* \.\.\. ok$' "$log" | grep -ciE "$1" || true; }

echo
echo "网盘接口模拟测试：通过 ${passed}，失败 ${failed}"
echo "  夸克：$(count quark)  百度：$(count baidu)  迅雷：$(count xunlei)  （按用例名统计，一条用例可能同时涉及多个平台）"
if [ "$failed" -ne 0 ] || [ "$passed" -eq 0 ]; then
  echo "网盘接口模拟测试未通过" >&2
  exit 1
fi
for platform in quark baidu xunlei; do
  if [ "$(count "$platform")" -eq 0 ]; then
    echo "没有 ${platform} 的模拟用例" >&2
    exit 1
  fi
done
