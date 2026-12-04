#!/usr/bin/env python3
"""把 libchewing-data 的 tsi.csv / word.csv 轉成 senti-ime 的 lexicon.tsv。

來源：https://github.com/chewing/libchewing-data （dict/chewing/，LGPL-2.1-or-later）
用法：convert_chewing.py tsi.csv word.csv > lexicon.tsv

轉換規則：
  - tsi.csv 格式為「詞,優先順序,注音」；輸出為「詞<TAB>注音<TAB>頻率」。
  - 優先順序 0（罕用字）在 MemLexicon 不合法，改成 ZERO_FREQ，排序仍在所有正數之後。
  - word.csv 中 tsi.csv 沒有的（字,注音）以 ZERO_FREQ 補上，讓破音／罕用讀法仍可輸入。
  - 單獨的聲調符號、無法解析的注音略過；詞本身是注音符號的（如「ㄝ」）也略過，避免蓋過真正的字。
  - 相同（詞,注音）重複時取最大值，避免 from_tsv 把頻率相加而灌水。
  - 依 data/zh/sandhi.txt 為變調讀音補上本調讀音（例如「不是」補 ㄅㄨˋ ㄕˋ），頻率相同。
"""
import sys
from pathlib import Path

ZERO_FREQ = 0.5
SANDHI = Path(__file__).resolve().parent.parent / "data" / "zh" / "sandhi.txt"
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


def sandhi_rules():
    rules = {}
    for line in SANDHI.read_text(encoding="utf-8").splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        ch, changed, citation = line.split("\t")
        rules.setdefault((ch, changed), []).append(citation)
    return rules


def citation_variants(text, zhuyin, rules):
    syls = zhuyin.split()
    if len(syls) != len(text):
        return []
    variants = [syls]
    for i, key in enumerate(zip(text, syls)):
        for citation in rules.get(key, []):
            variants += [v[:i] + [citation] + v[i + 1 :] for v in variants]
    return [" ".join(v) for v in variants[1:]]


def main(tsi, word):
    rules = sandhi_rules()
    restored = 0
    freq = {}
    skipped = 0
    for text, f, zhuyin in rows(tsi):
        zhuyin = " ".join(zhuyin.split())
        if not text.strip() or set(text) <= VALID or not valid_zhuyin(zhuyin):
            skipped += 1
            continue
        n = max(float(f), ZERO_FREQ)
        for z in [zhuyin] + citation_variants(text, zhuyin, rules):
            restored += z != zhuyin and (text, z) not in freq
            freq[(text, z)] = max(freq.get((text, z), 0), n)
    added = 0
    for text, _, zhuyin in rows(word):
        if set(text) <= VALID or not valid_zhuyin(zhuyin):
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
        f"輸出 {len(freq)} 筆（word.csv 補 {added}，本調補 {restored}，略過 {skipped}）",
        file=sys.stderr,
    )


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(*sys.argv[1:])
