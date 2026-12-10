import math
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent / "results"


def read(name, fname, kind):
    path = ROOT / name / fname
    if not path.is_file():
        return None
    out = []
    for line in path.read_text().splitlines():
        parts = line.split("\t")
        if len(parts) == 1:
            out.append(float(parts[0]))
        elif parts[0] == kind:
            out.append((parts[1], float(parts[2])))
    return out


def wilson(ok, n):
    if n == 0:
        return 0.0, 0.0
    z = 1.96
    p = ok / n
    d = 1 + z * z / n
    c = (p + z * z / (2 * n)) / d
    h = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / d
    return 100 * max(c - h, 0), 100 * min(c + h, 1)


def mcnemar(a, b):
    only_a = sum(1 for x, y in zip(a, b) if x and not y)
    only_b = sum(1 for x, y in zip(a, b) if y and not x)
    n = only_a + only_b
    if n == 0:
        return only_a, only_b, 1.0
    k = min(only_a, only_b)
    p = sum(math.comb(n, i) for i in range(k + 1)) / 2**n
    return only_a, only_b, min(1.0, 2 * p)


def flags(name, fname, kind):
    rows = read(name, fname, kind)
    if rows is None:
        return None
    if kind is None:
        return {str(i): v for i, v in enumerate(rows)}
    return dict(rows)


def bpc(name, fname):
    rows = read(name, fname, "b")
    if rows is None:
        return None
    return {i: v for i, v in rows}


def ghost(name):
    path = ROOT / name / "ghost.tsv"
    if not path.is_file():
        return None
    return [tuple(map(int, line.split("\t"))) for line in path.read_text().splitlines()]


def main():
    names = sys.argv[1:]
    if len(names) < 2:
        sys.exit("用法：compare.py <基準名稱> <名稱>...")
    base, others = names[0], names[1:]
    stems = sorted(
        {p.stem for n in names for p in (ROOT / n).glob("*.tsv")}
        - {"history", "replay", "ghost"}
    )
    sets = [(f"{s}．同音詞首選", f"{s}.tsv", "h") for s in stems]
    sets += [
        ("輸入紀錄．同音詞首選", "history.tsv", "h"),
        ("輸入紀錄．整句重打", "replay.tsv", None),
    ]
    print(f"基準：{base}（差值 = 對照 − 基準；p 為配對 McNemar 精確檢定）\n")
    for label, fname, kind in sets:
        series = {n: flags(n, fname, kind) for n in names}
        have = {n: s for n, s in series.items() if s}
        if base not in have:
            continue
        print(f"## {label}")
        for n, s in have.items():
            ok = sum(1 for v in s.values() if v)
            lo, hi = wilson(ok, len(s))
            print(f"  {n:<28}{100 * ok / len(s):6.1f}%  [{lo:.1f}, {hi:.1f}]  n={len(s)}")
        for n in others:
            if n not in have:
                continue
            ids = sorted(set(have[n]) & set(have[base]))
            dropped = max(len(have[n]), len(have[base])) - len(ids)
            a = [have[n][i] for i in ids]
            b = [have[base][i] for i in ids]
            only_n, only_b, p = mcnemar(a, b)
            diff = 100 * (sum(a) - sum(b)) / len(ids)
            verdict = "顯著" if p < 0.05 else "不顯著"
            note = f"，未配對 {dropped} 題已排除" if dropped else ""
            print(f"  {n} 對 {base}：{diff:+.1f} 個百分點（n={len(ids)}{note}），只有對照對 {only_n}、只有基準對 {only_b}，p={p:.3f}（{verdict}）")
        print()
    for label, fname in [(f"{s} 每字位元數", f"{s}.tsv") for s in stems] + [
        ("輸入紀錄每字位元數", "history.tsv")
    ]:
        vals = {n: bpc(n, fname) for n in names}
        if not vals[base]:
            continue
        print(f"## {label}：逐句 nats 的平均差（對照 − 基準），負值表示對照較好")
        for n in others:
            if not vals[n]:
                continue
            idx = sorted(set(vals[n]) & set(vals[base]))
            d = [vals[n][i] - vals[base][i] for i in idx]
            m = sum(d) / len(d)
            sd = math.sqrt(sum((x - m) ** 2 for x in d) / max(len(d) - 1, 1))
            se = sd / math.sqrt(len(d))
            print(f"  {n}：{m:+.2f} ± {1.96 * se:.2f} nats/句（n={len(d)}）")
        print()
    rows = {n: ghost(n) for n in names}
    if rows[base]:
        print("## 輸入紀錄．幽靈文字省字率（p 為逐句省字多寡的配對符號檢定）")
        for n, r in rows.items():
            if r:
                saved, chars = sum(s for s, _ in r), sum(c for _, c in r)
                print(f"  {n:<28}{100 * saved / max(chars, 1):6.1f}%  省 {saved}/{chars} 字  n={len(r)}")
        for n in others:
            if not rows[n]:
                continue
            pairs = list(zip(rows[n], rows[base]))
            more, fewer, p = mcnemar(
                [a[0] > b[0] for a, b in pairs], [b[0] > a[0] for a, b in pairs]
            )
            verdict = "顯著" if p < 0.05 else "不顯著"
            print(f"  {n} 對 {base}：對照省較多 {more} 句、基準省較多 {fewer} 句，p={p:.3f}（{verdict}）")
        print()


main()
