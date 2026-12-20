#!/usr/bin/env bash
# 发布门禁 1/4：单元测试覆盖率。
#
# 要求：行覆盖率与函数覆盖率 100%（Rust 核心 ydisks-core；前端逻辑层，范围与分支门槛见 vite.config.ts）。
#
# 用法：scripts/gate/coverage.sh            # 全部
#       scripts/gate/coverage.sh rust|web   # 只跑一部分
set -euo pipefail
cd "$(dirname "$0")/../.."

# 不计入：测试代码本身（*_tests.rs 与网盘模拟服务 http/mock.rs）。
# 不开 `tauri` 特性，窗口 / 命令 / 日志插件的装配层不编译，因此也不计入。
RUST_EXCLUDE='_tests\.rs$|http/mock\.rs$'

# 覆盖率固定用一个 Rust 版本：不同版本对“哪一行算可执行”归属不同。升级时改这里和 .github/workflows/gate.yml。
# 本机安装：rustup toolchain install 1.100.1 --profile minimal --component llvm-tools
#           cargo install cargo-llvm-cov --locked
RUST_COVERAGE_TOOLCHAIN="${RUST_COVERAGE_TOOLCHAIN:-1.100.1}"

rust() {
  echo "== Rust 覆盖率（行、函数 100%，Rust ${RUST_COVERAGE_TOOLCHAIN}）"
  local report="$PWD/src-tauri/target/coverage/rust.lcov" bin
  mkdir -p "$(dirname "$report")"
  # 把该版本的 cargo / rustc 放到 PATH 最前面（不依赖 rustup 的代理命令）。
  bin="$(dirname "$(rustup which --toolchain "$RUST_COVERAGE_TOOLCHAIN" cargo)")"
  (cd src-tauri && PATH="$bin:$PATH" cargo llvm-cov -p ydisks-core --no-default-features --locked \
    --ignore-filename-regex "$RUST_EXCLUDE" --lcov --output-path "$report")
  # 以 LCOV 的逐行记录为准：每一行源代码都执行过、每个函数都调用过。
  awk -F'[:,]' '
    /^SF:/ { file = substr($0, 4) }
    /^DA:/ { lines++; if ($3 == 0) { missed++; print "  未覆盖：" file ":" $2 } }
    /^FNF:/ { fnf += $2 } /^FNH:/ { fnh += $2 }
    END {
      printf "  行：%d/%d  函数：%d/%d\n", lines - missed, lines, fnh, fnf
      if (lines == 0 || missed > 0 || fnh < fnf) { print "Rust 覆盖率未达到 100%"; exit 1 }
    }' "$report"
}

web() {
  echo "== 前端覆盖率"
  npx vitest run --coverage --maxWorkers=2
}

case "${1:-all}" in
  rust) rust ;;
  web) web ;;
  all) rust; web ;;
  *) echo "用法：$0 [rust|web|all]" >&2; exit 2 ;;
esac
