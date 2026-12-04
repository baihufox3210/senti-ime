#!/usr/bin/env python3
"""把 FrequencyWords 的 en_50k.txt 轉成 senti-ime 的 english.txt。

來源：https://github.com/hermitdave/FrequencyWords （content/2018/en/，CC-BY-SA-4.0）
用法：convert_english.py en_50k.txt > english.txt

轉換規則：
  - en_50k.txt 格式為「字 出現次數」；輸出為「字<TAB>出現次數」。
  - 只保留純小寫英文字母的字；單一字母只保留 a 與 i。
  - 補上常用縮寫與開發用字，頻率至少為 BOOST，讓它們算作常用字。
  - 不在 TWO_LETTER 裡的雙字母字（多為人名、縮寫）頻率降為 1，避免搶走注音音節。
"""
import re
import sys

BOOST = 1_000_000
WORD = re.compile(r"[a-z]+")

CONTRACTIONS = """
ain't aren't can't couldn't didn't doesn't don't hadn't hasn't haven't he'd he'll
he's here's how's i'd i'll i'm i've isn't it'd it'll it's let's mightn't mustn't
needn't shan't she'd she'll she's shouldn't that'll that's there's they'd they'll
they're they've wasn't we'd we'll we're we've weren't what's where's who'd who'll
who's won't wouldn't you'd you'll you're you've
""".split()

TWO_LETTER = set("""
ah am an as at be by do eh go ha he hi hm if in is it me mr ms my no of oh ok on or
ow so to uh um up us we ya ye yo
""".split())

TECH = """
api app async auth backend bash bug cargo cli commit config cpu css debug deploy
docker fcitx frontend gcc git github gitlab gpu html http https ime json kubectl
linux llm localhost log merge npm pr python repo rust sql ssh sudo token ui url
vim wayland yaml
""".split()


def main(path):
    freq = {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            parts = line.split()
            if len(parts) != 2:
                continue
            word, count = parts
            if not WORD.fullmatch(word) or (len(word) == 1 and word not in "ai"):
                continue
            n = 1 if len(word) == 2 and word not in TWO_LETTER else int(count)
            freq[word] = max(freq.get(word, 0), n)
    for word in CONTRACTIONS + TECH:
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
