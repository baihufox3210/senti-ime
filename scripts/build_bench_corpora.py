import json
import random
import re
import sys
from pathlib import Path

CJK = re.compile(r"[一-鿿]")
ACTION = re.compile(r"\*[^*]*\*")


def usable(s):
    n = len(s)
    return 6 <= n <= 60 and len(CJK.findall(s)) / n >= 0.6


def sample(lines, count, seed):
    unique = sorted(set(lines))
    random.Random(seed).shuffle(unique)
    return unique[:count]


def common_voice(path, count):
    rows = path.read_text(encoding="utf-8").splitlines()[1:]
    lines = []
    for row in rows:
        cols = row.split("\t")
        if len(cols) > 1:
            s = cols[1].strip()
            if usable(s):
                lines.append(s)
    return sample(lines, count, 20261208)


def chat(path, count):
    lines = []
    for item in json.loads(path.read_text(encoding="utf-8")):
        for field in ("input", "output"):
            text = ACTION.sub("", item.get(field, ""))
            for piece in re.split(r"(?<=[。！？!?])", text):
                s = piece.strip()
                if usable(s):
                    lines.append(s)
    return sample(lines, count, 20261208)


def main():
    if len(sys.argv) != 4:
        sys.exit("用法：build_bench_corpora.py <validated_sentences.tsv> <hant_rp_chat.json> <輸出資料夾>")
    cv, rp, out = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    out.mkdir(parents=True, exist_ok=True)
    sets = {
        "commonvoice.txt": (
            "Common Voice 25.0 zh-TW 朗讀句子（CC0-1.0，OpenFormosa/common_voice_25_zh-TW），固定種子抽樣",
            common_voice(cv, 2000),
        ),
        "chat.txt": (
            "Tarklanse/Traditional_Chinese_roleplay_chat_Dataset（CC-BY-SA-4.0）對話句子，固定種子抽樣",
            chat(rp, 1500),
        ),
    }
    for name, (header, lines) in sets.items():
        (out / name).write_text(f"# {header}\n" + "\n".join(lines) + "\n", encoding="utf-8")
        print(f"{name}: {len(lines)} 句")


main()
