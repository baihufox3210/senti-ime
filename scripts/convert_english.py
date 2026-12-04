#!/usr/bin/env python3
"""把 FrequencyWords 的 en_50k.txt 轉成 senti-ime 的 english.txt。

來源：https://github.com/hermitdave/FrequencyWords （content/2018/en/，CC-BY-SA-4.0）
用法：convert_english.py en_50k.txt > english.txt

轉換規則：
  - en_50k.txt 格式為「字 出現次數」；輸出為「字<TAB>出現次數」。
  - 只保留純小寫英文字母的字；單一字母只保留 a 與 i。
  - 補充字表見 data/en/extra.txt。
"""
import re
import sys
from pathlib import Path

BOOST = 1_000_000
WORD = re.compile(r"[a-z]+")
EXTRA = Path(__file__).resolve().parent.parent / "data" / "en" / "extra.txt"


def sections(path):
    out = {}
    name = None
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("[") and line.endswith("]"):
            name = line[1:-1]
            out.setdefault(name, [])
        elif name:
            out[name].extend(line.split())
    return out


def main(path):
    extra = sections(EXTRA)
    two_letter = set(extra["two_letter"])
    freq = {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            parts = line.split()
            if len(parts) != 2:
                continue
            word, count = parts
            if not WORD.fullmatch(word) or (len(word) == 1 and word not in "ai"):
                continue
            n = 1 if len(word) == 2 and word not in two_letter else int(count)
            freq[word] = max(freq.get(word, 0), n)
    for word in extra["contractions"] + extra["tech"]:
        freq[word] = max(freq.get(word, 0), BOOST)

    out = sys.stdout
    out.write(
        "# 由 FrequencyWords 的 content/2018/en/en_50k.txt 轉換"
        "（CC-BY-SA-4.0，Copyright (c) Hermit Dave）\n"
        "# 格式：字<TAB>出現次數；由 scripts/convert_english.py 產生\n"
    )
    for word, n in sorted(freq.items(), key=lambda kv: (-kv[1], kv[0])):
        out.write(f"{word}\t{n}\n")
    print(f"輸出 {len(freq)} 字", file=sys.stderr)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
