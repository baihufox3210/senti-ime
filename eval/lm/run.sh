#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
[ $# -ge 2 ] || { echo "用法：eval/lm/run.sh <名稱> <model.gguf>" >&2; exit 2; }
name="$1"; model="$2"
out="eval/lm/results"
mkdir -p "$out"
cargo run --release --locked -q -p ime-predictor --features llama --example lm_bench -- \
  "$model" eval/lm "$out/$name.json" > "$out/$name.txt"
cat "$out/$name.txt"
if command -v llama-perplexity >/dev/null 2>&1; then
  ppl=$(llama-perplexity -m "$model" -f eval/lm/heldout.txt -c 128 -ngl 99 2>&1 \
    | sed -n 's/.*Final estimate: PPL = \([0-9.]*\) +\/- \([0-9.]*\).*/\1 ± \2/p')
  echo "== 留存集困惑度（越低越好，-c 128）：${ppl:-失敗}"
  echo "ppl ${ppl:-failed}" >> "$out/$name.txt"
else
  echo "未安裝 llama-perplexity，略過困惑度"
fi
