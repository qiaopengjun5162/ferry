#!/usr/bin/env bash
# Kani 有界模型检查 runner（借鉴 factseal 的隔离跑法）。
#
# 差别与目的：
#   1. 逐 harness 隔离运行 + 单独超时预算（一条爆内存不拖垮整批）；
#   2. 结果写 proofs/kani_results.tsv，并绑定被证源码的 sha256；
#      源码变了旧 PASS 自动作废，proof-honesty 门禁也会拒绝过期收据；
#   3. 已 PASS 且源码指纹一致的可跳过（--force 强制重跑）。
#
# 用法：
#   bash scripts/kani.sh                 # 跑 proofs/connection_kani.rs 里全部 harness
#   bash scripts/kani.sh --force         # 强制全部重跑
#   bash scripts/kani.sh --harness NAME  # 只跑一条
# 环境变量：KANI_BUDGET_S=300
set -uo pipefail
cd "$(dirname "$0")/.." || exit 2

BUDGET_S="${KANI_BUDGET_S:-300}"
FORCE=0
ONLY=""
while [ $# -gt 0 ]; do
  case "$1" in
    --force) FORCE=1 ;;
    --harness)
      shift
      ONLY="${1:-}"
      ;;
    *) BUDGET_S="$1" ;;
  esac
  shift
done

PROOF_SRC="proofs/connection_kani.rs"
RESULT="proofs/kani_results.tsv"
LOGDIR="${CARGO_TARGET_DIR:-target}/kani-logs"
mkdir -p proofs "$LOGDIR"
[ -f "$RESULT" ] || printf 'harness\tstatus\tsource_sha\twall_s\tkani_version\n' > "$RESULT"

KANI_VER="$(kani --version 2>/dev/null | head -1 | awk '{for(i=1;i<=NF;i++) if($i ~ /^[0-9]/){print $i; exit}}')"
KANI_VER="${KANI_VER:-unknown}"
SOURCE_SHA="$(cat src/device/attach.rs "$PROOF_SRC" | shasum -a 256 | awk '{print $1}')"

cleanup_kani() {
  pkill -9 -x cbmc 2>/dev/null || true
  pkill -9 -f 'kani-driver' 2>/dev/null || true
}

run_budget() {
  local secs="$1"
  shift
  if command -v timeout >/dev/null 2>&1; then
    timeout --kill-after=15 "$secs" "$@"
  else
    perl -e 'alarm shift; exec @ARGV or die "exec: $!"' "$secs" "$@"
  fi
}

HARNESSES="$(grep -oE '^fn (proof_[A-Za-z0-9_]+)' "$PROOF_SRC" | awk '{print $2}')"
pass=0
fail=0
skip=0
total=0
while IFS= read -r h; do
  [ -z "$h" ] && continue
  if [ -n "$ONLY" ] && [ "$h" != "$ONLY" ]; then continue; fi
  total=$((total + 1))
  if [ "$FORCE" -eq 0 ] && [ -z "$ONLY" ] && awk -F'\t' -v h="$h" -v s="$SOURCE_SHA" \
    '$1==h && $2=="PASS" && $3==s {f=1} END{exit !f}' "$RESULT"; then
    echo "[skip] $h (已 PASS 且源码指纹一致；--force 可重跑)"
    skip=$((skip + 1))
    continue
  fi
  cleanup_kani
  logf="${LOGDIR}/${h}.log"
  start=$(date +%s)
  run_budget "$BUDGET_S" kani "$PROOF_SRC" --harness "$h" --exact --output-format terse >"$logf" 2>&1
  ec=$?
  wall=$(( $(date +%s) - start ))
  if grep -q "VERIFICATION:- SUCCESSFUL" "$logf"; then
    status="PASS"
    pass=$((pass + 1))
  elif [ "$ec" -eq 124 ] || [ "$ec" -eq 142 ] || [ "$ec" -eq 137 ] || [ "$wall" -ge "$BUDGET_S" ]; then
    status="TIMEOUT"
    fail=$((fail + 1))
  else
    status="FAIL($ec)"
    fail=$((fail + 1))
  fi
  awk -F'\t' -v h="$h" '$1!=h' "$RESULT" >"${RESULT}.tmp" && mv "${RESULT}.tmp" "$RESULT"
  printf '%s\t%s\t%s\t%s\t%s\n' "$h" "$status" "$SOURCE_SHA" "$wall" "$KANI_VER" >>"$RESULT"
  printf '[%s] %s -> %s (%ss)\n' "$(date +%H:%M:%S)" "$h" "$status" "$wall"
  cleanup_kani
done <<<"$HARNESSES"

echo "----- results ($RESULT) -----"
column -t -s $'\t' "$RESULT" 2>/dev/null || cat "$RESULT"
echo "-----------------------------"
echo "kani: total=$total pass=$pass fail=$fail skip=$skip"
[ "$fail" -eq 0 ]
