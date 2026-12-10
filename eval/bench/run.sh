#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
[ $# -ge 2 ] || { echo "用法：eval/bench/run.sh <名稱> <model.gguf> [句數，預設 1500；0 = 不用輸入紀錄]" >&2; exit 2; }
name="$1"; model="$2"; n="${3:-1500}"
export IME_LLAMA_MODEL="$model"
export IME_LEXICON="${IME_LEXICON:-/usr/share/senti-ime/lexicon.tsv}"
export IME_ENGLISH="${IME_ENGLISH:-/usr/share/senti-ime/english.txt}"
[ -f "$IME_LEXICON" ] || { echo "需要完整詞庫：請設定 IME_LEXICON（scripts/fetch_lexicon.sh）" >&2; exit 2; }
out="eval/bench/results/$name"
mkdir -p "$out"
cargo build --release --locked -q -p ime-cli --features vulkan
cli=target/release/ime-cli

{
  echo "模型：$model"
  for corpus in eval/lm/heldout.txt eval/bench/corpora/*.txt; do
    [ -f "$corpus" ] || continue
    stem=$(basename "$corpus" .txt)
    echo "== 語料 $stem（$corpus）"
    $cli bench-lm --corpus "$corpus" --out "$out/$stem.tsv"
  done
} > "$out/report.txt"

if [ "$n" -gt 0 ]; then
  {
    echo "== 輸入紀錄前 $n 句（真實打字，只含統計）"
    $cli bench-lm --history --limit "$n" --out "$out/history.tsv"
    echo "-- 重打整句（完整引擎＋模型）"
    $cli replay --llm --first "$n" --out "$out/replay.tsv"
    echo "-- 幽靈文字（只看語言模型；常用片語與模型無關）"
    $cli ghost-replay --no-phrases --first "$n" --out "$out/ghost.tsv"
  } >> "$out/report.txt"
fi

cargo run --release --locked -q -p ime-predictor --features vulkan --example lm_bench -- \
  "$model" eval/lm "$out/lm_bench.json" > "$out/lm_bench.txt"
{
  echo "== 候選重排與幽靈文字（作者撰寫，偏袒微調模型，僅供參考）"
  cat "$out/lm_bench.txt"
} >> "$out/report.txt"

cat "$out/report.txt"
