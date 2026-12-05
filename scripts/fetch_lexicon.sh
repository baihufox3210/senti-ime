#!/usr/bin/env bash
set -euo pipefail

CHEWING=v2026.3.22
CHEWING_BASE=https://raw.githubusercontent.com/chewing/libchewing-data/$CHEWING/dict/chewing
FREQWORDS=525f9b560de45753a5ea01069454e72e9aa541c6
FREQWORDS_URL=https://raw.githubusercontent.com/hermitdave/FrequencyWords/$FREQWORDS/content/2018/en/en_50k.txt
SUMS="c889a1ac3ae1901b3f8f62748bc41b958f010bf995f7f88dbaf9e3494f341428  tsi.csv
da55b8e599c1389bc486453554f3410cf9c621d0ffff0ce38855698d26b3892a  word.csv
5351ff405b1126ef555791dd4d9798a48e3e9a501a9fc481a9da957752cfb458  en_50k.txt"

usage() {
    echo "用法：$0 [--from 資料夾] [目標目錄]" >&2
    echo "  下載 libchewing-data $CHEWING（LGPL-2.1-or-later）與 FrequencyWords（CC-BY-SA-4.0）" >&2
    echo "  轉換成 lexicon.tsv 與 english.txt 後安裝" >&2
    echo "  --from 資料夾：不連網，改用該資料夾裡事先下載好的 tsi.csv、word.csv、en_50k.txt" >&2
    echo "  未指定目錄時安裝到 \${XDG_DATA_HOME:-~/.local/share}/senti-ime" >&2
    echo "  打包時可指定 \"\$pkgdir/usr/share/senti-ime\"" >&2
    echo "  需要的檔案網址：" >&2
    echo "    $CHEWING_BASE/tsi.csv" >&2
    echo "    $CHEWING_BASE/word.csv" >&2
    echo "    $FREQWORDS_URL" >&2
    exit 2
}

offline=
if [[ ${1-} == --from ]]; then
    [[ $# -ge 2 && -d $2 ]] || usage
    offline=$2
    shift 2
fi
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

fetch() {
    if [[ -n $offline ]]; then
        [[ -f $offline/$1 ]] || { echo "找不到 $offline/$1" >&2; exit 1; }
        cp "$offline/$1" "$tmp/$1"
    else
        curl -fsSL --proto '=https' --tlsv1.2 -o "$tmp/$1" "$2"
    fi
}
fetch tsi.csv "$CHEWING_BASE/tsi.csv"
fetch word.csv "$CHEWING_BASE/word.csv"
fetch en_50k.txt "$FREQWORDS_URL"
(cd "$tmp" && sha256sum --quiet -c <<<"$SUMS")

python3 -I "$here/convert_chewing.py" "$tmp/tsi.csv" "$tmp/word.csv" >"$tmp/lexicon.tsv"
python3 -I "$here/convert_english.py" "$tmp/en_50k.txt" >"$tmp/english.txt"
install -m 644 "$tmp/lexicon.tsv" "$dest/lexicon.tsv"
install -m 644 "$tmp/english.txt" "$dest/english.txt"
echo "已安裝 $dest/lexicon.tsv 與 $dest/english.txt" >&2
