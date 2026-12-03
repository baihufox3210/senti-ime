#!/usr/bin/env python3
"""把 libchewing-data 的 tsi.csv / word.csv 轉成 senti-ime 的 lexicon.tsv。

來源：https://github.com/chewing/libchewing-data （dict/chewing/，LGPL-2.1-or-later）
用法：convert_chewing.py tsi.csv word.csv > lexicon.tsv

轉換規則：
  - tsi.csv 格式為「詞,優先順序,注音」；輸出為「詞<TAB>注音<TAB>頻率」。
  - 優先順序 0（罕用字）在 MemLexicon 不合法，改成 ZERO_FREQ，排序仍在所有正數之後。
  - word.csv 中 tsi.csv 沒有的（字,注音）以 ZERO_FREQ 補上，讓破音／罕用讀法仍可輸入。
  - 單獨的聲調符號、無法解析的注音略過。
  - 相同（詞,注音）重複時取最大值，避免 from_tsv 把頻率相加而灌水。
"""
import sys

ZERO_FREQ = 0.5
TONES = "ˉˊˇˋ˙"
INITIALS = "ㄅㄆㄇㄈㄉㄊㄋㄌㄍㄎㄏㄐㄑㄒㄓㄔㄕㄖㄗㄘㄙ"
MEDIALS = "ㄧㄨㄩ"
RIMES = "ㄚㄛㄜㄝㄞㄟㄠㄡㄢㄣㄤㄥㄦ"
VALID = set(INITIALS + MEDIALS + RIMES + TONES)


def rows(path):
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.rstrip("\r\n")
            if not line or line.startswith("#"):
                continue
            parts = line.split(",")
            if len(parts) != 3:
                continue
            yield parts


def valid_zhuyin(z):
    syls = z.split()
    return bool(syls) and all(
        set(s) <= VALID and any(c not in TONES for c in s) for s in syls
    )


def main(tsi, word):
    freq = {}
    skipped = 0
    for text, f, zhuyin in rows(tsi):
        zhuyin = " ".join(zhuyin.split())
        if not text.strip() or not valid_zhuyin(zhuyin):
            skipped += 1
            continue
        n = max(float(f), ZERO_FREQ)
        key = (text, zhuyin)
        freq[key] = max(freq.get(key, 0), n)
    added = 0
    for text, _, zhuyin in rows(word):
        if not valid_zhuyin(zhuyin):
            skipped += 1
            continue
        if (text, zhuyin) not in freq:
            freq[(text, zhuyin)] = ZERO_FREQ
            added += 1

    out = sys.stdout
    out.write(
        "# 由 libchewing-data 的 dict/chewing/tsi.csv 與 word.csv 轉換"
        "（LGPL-2.1-or-later，Copyright (c) libchewing Core Team）\n"
        "# 格式：詞<TAB>注音<TAB>優先順序（原 0 以 0.5 表示）；由 scripts/convert_chewing.py 產生\n"
    )
    for (text, zhuyin), n in freq.items():
        out.write(f"{text}\t{zhuyin}\t{int(n) if n == int(n) else n}\n")
    print(
        f"輸出 {len(freq)} 筆（word.csv 補 {added}，略過 {skipped}）", file=sys.stderr
    )


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(*sys.argv[1:])
