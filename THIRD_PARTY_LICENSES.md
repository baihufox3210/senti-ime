# Third-party licenses

senti-ime itself is released under the [MIT License](LICENSE). This file lists everything else that is downloaded, linked or loaded when you build, package or run it, and what each license asks of you.

Last reviewed: 2026-12-05.

## At a glance

| Component | License | Ships as | Obligation when redistributing |
|---|---|---|---|
| [libchewing-data](https://github.com/chewing/libchewing-data) lexicon | LGPL-2.1-or-later | Data file `lexicon.tsv`, downloaded at install time | Keep the notice; the file stays replaceable by the user |
| [FrequencyWords](https://github.com/hermitdave/FrequencyWords) word list | CC-BY-SA-4.0 | Data file `english.txt`, downloaded at install time | Credit the authors and keep the converted list under CC-BY-SA-4.0 |
| [senti-ime-v2-0.26B](https://huggingface.co/baihufox/senti-ime-v2-0.26B) model | CC-BY-NC-SA-4.0 | Data file `model.gguf`, downloaded at install time | Non-commercial use only; credit and share alike |
| Corpus word-pair and frequency tables | Statistics derived from ODC-By text, see below | Data files `bigram.tsv` and `unigram.tsv`, packaged with the PKGBUILD | Credit the source below |
| [llama.cpp](https://github.com/ggml-org/llama.cpp) | MIT | Statically linked into the daemon (`llama` feature) | Include the MIT notice |
| Rust crates (151) | Permissive, see below | Statically linked into every binary | Include each crate's notice |
| Qt 6 | LGPL-3.0 or commercial | Dynamically linked by `senti-ime-manager` | Link dynamically; allow relinking |
| fcitx5 | LGPL-2.1-or-later | Loaded as a plugin host by `shells/fcitx5` | None beyond normal use |

Nothing in the first three rows is compiled into a binary. The program reads them from `~/.local/share/senti-ime/` or `/usr/share/senti-ime/` at run time, so their licenses do not reach the code.

## Data and model files

### Chinese lexicon

- **Source**: `tsi.csv` and `word.csv` from libchewing-data, tag `v2026.3.22`.
- **License**: LGPL-2.1-or-later, Copyright (c) libchewing Core Team.
- **How it was checked**: the `dc:license` and `dc:rights` header lines of the downloaded `tsi.csv`. The repository has no separate license file.
- **Conversion**: `scripts/convert_chewing.py` produces `lexicon.tsv`. The converted file keeps the original license.
- **Integrity**: `scripts/fetch_lexicon.sh` and the PKGBUILD pin the tag and verify SHA-256.

### English word list

- **Source**: `content/2018/en/en_50k.txt` from FrequencyWords, pinned to commit `525f9b5`.
- **License**: CC-BY-SA-4.0 for the content, MIT for the repository's code. Copyright (c) Hermit Dave.
- **Origin of the data**: word counts from OpenSubtitles via OPUS. Downstream projects credit OpenSubtitles as well, so this file does the same.
- **Conversion**: `scripts/convert_english.py` produces `english.txt`. Because CC-BY-SA is a share-alike license, the converted list must stay under CC-BY-SA-4.0.

### Corpus word pairs and frequency corrections

- **Files**: `bigram.tsv`, about 2.8 million word pairs with a log-ratio bonus (`。` marks the start or end of a sentence), and `unigram.tsv`, about 110,000 words with the log ratio between their corpus and lexicon frequencies. Both are built by `ime-cli ngram` (pairs seen at least 5 times, weight 0.8) and packaged as `/usr/share/senti-ime/bigram.tsv` and `/usr/share/senti-ime/unigram.tsv`.
- **What they contain**: only counts-derived numbers for lexicon words and pairs of them. They hold no sentences and no text from the corpus beyond the one or two words of each row.
- **Built from**: native Traditional Chinese web text, the first two shards of [erhwenkuo/c4-chinese-zhtw](https://huggingface.co/datasets/erhwenkuo/c4-chinese-zhtw) (zh-TW C4, ODC-By 1.0, which asks for attribution).
- **Not reproducible from this repository**: the corpus is about a gigabyte and lives outside it, so the files are not committed. They are published as assets of the GitHub releases `data-bigram-610b008` and `data-unigram-3f95c51`, which the PKGBUILD downloads and checks by SHA-256.

### Language model

- **Source**: `senti-ime-v2-0.26B-Q4_K_M.gguf` from [baihufox/senti-ime-v2-0.26B](https://huggingface.co/baihufox/senti-ime-v2-0.26B), pinned to revision `4bc4ea9`. A 264M-parameter model pretrained from scratch with the project's own tokenizer, then quantized.
- **License**: CC-BY-NC-SA-4.0, because the pretraining corpus included Taiwan-Text-Excellence-2B, which forbids commercial use. The package as a whole therefore may not be used commercially while this model is the default. Replace `model.gguf` with another model to lift that limit.
- **Not derived from Qwen weights**: the architecture follows Qwen3.5 (Gated DeltaNet), but the weights are trained from scratch.

## Linked code

### llama.cpp

Built from source by the `llama-cpp-2` crate when the daemon is compiled with `--features llama`. MIT License, Copyright (c) The ggml authors.

### Qt 6

Used only by `shells/manager`. The manager links Qt dynamically, which is what the LGPL-3.0 requires for a closed or differently licensed application. Do not statically link Qt into it.

### fcitx5

`shells/fcitx5` builds a plugin that fcitx5 loads. fcitx5 is LGPL-2.1-or-later.

## Rust crates

All 151 crates.io packages in `Cargo.lock` carry permissive licenses. Where a crate offers a choice, senti-ime takes the MIT option.

| License expression | Crates |
|---|---|
| `MIT OR Apache-2.0` | 95 |
| `Apache-2.0 OR MIT` | 28 |
| `MIT` | 16 |
| `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 4 |
| `Unlicense OR MIT` | 3 |
| `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | 2 |
| `MIT/Apache-2.0` | 1 |
| `BSD-3-Clause` | 1 |
| `(MIT OR Apache-2.0) AND Unicode-3.0` | 1 |

Two entries are not plain dual licenses:

- `subtle` is BSD-3-Clause. Binary redistribution must reproduce its copyright notice and disclaimer.
- `unicode-ident` also includes data under Unicode-3.0, which asks for its notice to be kept.

Regenerate the table after changing dependencies:

```sh
cargo metadata --format-version 1 --locked | python3 -I -c "
import json, sys, collections
m = json.load(sys.stdin)
c = collections.Counter(p['license'] or 'NONE' for p in m['packages'] if p['source'])
for k, v in c.most_common(): print(v, k)"
```

## Verification status

| Item | Checked against |
|---|---|
| libchewing-data | License header of the downloaded `tsi.csv` |
| FrequencyWords | Repository README via web search |
| llama.cpp | Repository page via web search |
| Rust crates | `cargo metadata` on `Cargo.lock` |
| Qt 6, fcitx5 | Not checked at the source; taken from general knowledge |
