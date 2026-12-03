#!/usr/bin/env bash
set -euo pipefail

VERSION=v2026.3.22
BASE=https://raw.githubusercontent.com/chewing/libchewing-data/$VERSION/dict/chewing
SUMS="c889a1ac3ae1901b3f8f62748bc41b958f010bf995f7f88dbaf9e3494f341428  tsi.csv
da55b8e599c1389bc486453554f3410cf9c621d0ffff0ce38855698d26b3892a  word.csv"

usage() {
    echo "用法：$0 [目標目錄]" >&2
    echo "  下載 libchewing-data $VERSION（LGPL-2.1-or-later），轉換成 lexicon.tsv 後安裝" >&2
    echo "  未指定目錄時安裝到 \${XDG_DATA_HOME:-~/.local/share}/senti-ime" >&2
    echo "  打包時可指定 \"\$pkgdir/usr/share/senti-ime\"" >&2
    exit 2
}

[[ $# -le 1 ]] || usage
[[ ${1-} != -h && ${1-} != --help ]] || usage

here=$(cd "$(dirname "$0")" && pwd)
if [[ $# -eq 1 ]]; then
    dest=$1
    install -d -m 755 "$dest"
else
    dest=${XDG_DATA_HOME:-$HOME/.local/share}/senti-ime
    [[ -d $dest ]] || install -d -m 700 "$dest"
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

for f in tsi.csv word.csv; do
    curl -fsSL --proto '=https' --tlsv1.2 -o "$tmp/$f" "$BASE/$f"
done
(cd "$tmp" && sha256sum --quiet -c <<<"$SUMS")

python3 -I "$here/convert_chewing.py" "$tmp/tsi.csv" "$tmp/word.csv" >"$tmp/lexicon.tsv"
install -m 644 "$tmp/lexicon.tsv" "$dest/lexicon.tsv"
echo "已安裝 $dest/lexicon.tsv（libchewing-data $VERSION）" >&2
