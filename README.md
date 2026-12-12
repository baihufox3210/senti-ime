<img src="shells/fcitx5/icons/hicolor/scalable/apps/senti-ime.svg" alt="senti-ime" width="96">

# senti-ime

[![CI](https://github.com/baihufox3210/senti-ime/actions/workflows/ci.yml/badge.svg)](https://github.com/baihufox3210/senti-ime/actions/workflows/ci.yml)
[![Rust 2024](https://img.shields.io/badge/Rust-2024_edition-DEA584?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![fcitx5](https://img.shields.io/badge/fcitx5-addon-2E7D32)](https://fcitx-im.org/)
[![Qt 6](https://img.shields.io/badge/Qt-6.5%2B-41CD52?logo=qt&logoColor=white)](https://www.qt.io/)
[![Arch Linux](https://img.shields.io/badge/Arch_Linux-PKGBUILD-1793D1?logo=archlinux&logoColor=white)](#arch-linux-recommended)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)

A mixed Chinese–English Zhuyin (Bopomofo) input method for fcitx5, using the Dachen keyboard layout. There is no mode switch: type Chinese and English together, with a small on-device language model helping to pick characters. **All data stays on your computer and nothing is sent over the network** (the only network access is a model download you start yourself in the manager).

## Features

- **Mixed typing**: typing `hello su3cl3` gives "hello 你好". The engine decides which keys are English words and which are Zhuyin.
- **Whole-sentence conversion**: picks the most fluent sentence from word frequencies and context, and remembers the characters you choose.
- **Context-aware candidates** (no language model needed): the candidate list is ordered by the words around the one you are fixing, including text already in the document, and by what you chose recently. Homophones with the same dictionary frequency (在/再) are told apart by how many dictionary words use each character. Recent choices count more than old ones (the weight halves every 60 days).
- **Language model assistance** (optional): runs a GGUF model locally through llama.cpp (on the CPU; a Vulkan GPU build is optional) to refine character choices, and shows a gray ghost-text hint after the cursor for what you may type next. A hint appears only when the model is confident enough. Phrases you have typed at least three times the same way are suggested straight from your own history, without waiting for the model. Pressing Backspace on an automatic fix twice for the same change stops that fix from being made again.
- **English candidates**: ships with a frequency-ranked word list of about 47,000 words. Press `↓` on an English word to list spelling fixes (teh → the), inflections (go → went) and completions (hel → hello).
- **Context-aware English**: finished English words are passed to the language model, which fixes inflections and commonly confused words from context, for example "I go to school yesterday" → went and "their is a cat" → there. Press Backspace to undo. Sentence starts and `i` are capitalized automatically.
- **Full-width punctuation**: like Microsoft Zhuyin, use `Ctrl` plus a punctuation key (`Ctrl` `Shift` for symbols that need Shift). Plain punctuation keys stay half-width.
- **Typo tolerance**: wrong tones, adjacent-key slips and one extra or missing key are all recovered automatically. Correctly typed readings always win.
- **Personalization**: ranking adapts to the words you choose, remembers words you often put together (for example "他" is often followed by "在"), and learns new words you compose yourself, such as names. Input history is encrypted before it is written to disk. Input in password fields, terminals and password managers is never recorded, and history is kept for 180 days. Terminals and password managers are recognised both by the flags fcitx5 reports and by program name (`data/privacy.txt`), because many terminals do not set the terminal flag.

## Installation

### Arch Linux (recommended)

Download the prebuilt package from the latest release and install it:

```sh
curl -LO https://github.com/baihufox3210/senti-ime/releases/latest/download/senti-ime-x86_64.pkg.tar.zst
curl -LO https://github.com/baihufox3210/senti-ime/releases/latest/download/SHA256SUMS
sha256sum -c SHA256SUMS
sudo pacman -U senti-ime-x86_64.pkg.tar.zst
systemctl --user enable --now senti-ime-daemon
fcitx5 -rd
```

Then add the "Senti 注音" input method in the fcitx5 configuration (`fcitx5-configtool`). To upgrade, run the same `curl` and `pacman -U` commands again and restart the daemon with `systemctl --user restart senti-ime-daemon`.

To build the package yourself instead:

```sh
git clone https://github.com/baihufox3210/senti-ime.git
cd senti-ime/dist/arch
makepkg -si
```

The package contains the daemon (with llama.cpp, running on the CPU), the fcitx5 addon, the systemd user service, the Chewing lexicon and the English word list (downloaded from libchewing-data and FrequencyWords at build time and converted), and the language model senti-ime-v2-0.26B Q4_K_M (about 170 MB, CC-BY-NC-SA-4.0, non-commercial use only). Every download is pinned to a fixed version and verified by SHA-256.

### Manual installation

Requires Rust (stable), CMake, clang, the fcitx5 development files, Qt 6.5 or newer (Qt Quick Controls, only for the personal dictionary manager) and Python 3.

```sh
cargo build --release --locked -p ime-daemon --features llama
sudo install -Dm755 target/release/senti-ime-daemon /usr/bin/senti-ime-daemon

cmake -S shells/fcitx5 -B build/fcitx5 -DCMAKE_INSTALL_PREFIX=/usr
cmake --build build/fcitx5
sudo cmake --install build/fcitx5

cmake -S shells/manager -B build/manager -DCMAKE_INSTALL_PREFIX=/usr
cmake --build build/manager
sudo cmake --install build/manager

install -Dm644 dist/systemd/senti-ime-daemon.service ~/.config/systemd/user/senti-ime-daemon.service
systemctl --user enable --now senti-ime-daemon

scripts/fetch_lexicon.sh
```

On a machine without network access, download the three files listed by `scripts/fetch_lexicon.sh --help` on another machine, copy them into one folder and run `scripts/fetch_lexicon.sh --from FOLDER`. The checksums are still verified.

Put the language model at `~/.local/share/senti-ime/models/model.gguf`. Use `senti-ime-v2-0.26B-Q4_K_M.gguf` from [baihufox/senti-ime-v2-0.26B](https://huggingface.co/baihufox/senti-ime-v2-0.26B) (CC-BY-NC-SA-4.0, non-commercial use only). Other Qwen3.5-architecture GGUF files also load, but the ggml-org build of Qwen3.5-0.8B merges `ssm_alpha` and `ssm_beta` into a single tensor, which the bundled llama.cpp cannot load; use the unsloth build of it instead. Without a model the input method still works, just without model assistance.

## Usage

| Key | Action |
|---|---|
| Zhuyin keys (Dachen) | Type Zhuyin; pressing a tone key converts the syllable to Chinese |
| Uppercase letter | Force English |
| `Tab` | Toggle the word before the cursor between Chinese and English; after punctuation, toggle full-width/half-width |
| `↓` | Open candidates (Chinese or English): with the cursor at the end it selects the word before the cursor, elsewhere the word after it. The last Chinese candidate is the Zhuyin itself (such as ㄅㄚˋ), for typing the symbols; it is not recorded in the input history. Choose with `1`–`9`, Space or `Enter`; `PageUp`/`PageDown` change page |
| `←` `→` (in candidates) | Previous/next page; the top of the window shows "page a/b". `↑` `↓` move the highlight one by one |
| `←` `→` `Home` `End` | Move the cursor by syllable (when candidates are closed) |
| `→` (at the end) | Accept the gray hint |
| `Shift` + `→` (at the end) | Accept only the next word of the gray hint; the rest stays shown |
| `Backspace` `Delete` | Delete one character at a time for converted text, one key at a time for Zhuyin and English still being typed |
| `Enter` | Commit |
| `Esc` | Clear the whole input |

Full-width punctuation (the mapping is in `data/zh/punctuation.txt`):

| Key | Output | Key | Output |
|---|---|---|---|
| `Ctrl` `,` | ， | `Ctrl` `Shift` `/` | ？ |
| `Ctrl` `.` | 。 | `Ctrl` `Shift` `1` | ！ |
| `Ctrl` `;` | ； | `Ctrl` `Shift` `;` | ： |
| `Ctrl` `'` | 、 | `Ctrl` `Shift` `[` `]` | 『 』 |
| `Ctrl` `[` `]` | 「 」 | `Ctrl` `Shift` `9` `0` | （ ） |
| `Ctrl` `/` | ／ | `Ctrl` `Shift` `,` `.` | 《 》 |
| | | `Ctrl` `Shift` `` ` `` | ～ |

When the composition is empty the punctuation is committed immediately; otherwise it is added to the composition and committed with the sentence. In a terminal `Ctrl` `[` is the same as Esc, so it is passed straight to the program. The fcitx5 clipboard addon uses `Ctrl` `;` by default; to type "；" you first need to change its trigger key in the fcitx5 settings.

## Personal dictionary manager

`senti-ime-manager` is a small Qt/QML window (it follows the system dark or light theme) that manages what the input method remembers through the daemon:

- **Personal words**: lists automatically learned and manually added words. "Forget" removes every trace of a word from the history (learned word, chosen characters, word pairings) immediately. "Clear all learned words" keeps selection frequencies and word pairings. "Clear all input history" wipes everything.
- **Add a word**: enter the word and its Zhuyin separated by spaces. If the Zhuyin is left empty, the most common reading of each character is filled in from the lexicon. Manually added words are exempt from the 180-day retention period and can only be removed by hand.
- **Language model**: shows the model in use and its state, lists the `.gguf` files in `~/.local/share/senti-ime/models/` and `/usr/share/senti-ime/models/`, and switches to the one you pick right away, without restarting the daemon. If the new model fails to load, the current one keeps running. The choice is remembered in `~/.config/senti-ime/model`; switching back to the bundled model removes that file. The official senti-ime-v2 builds (Q4_K_M, Q8_0, BF16) can be downloaded from Hugging Face into the personal folder; each download is pinned to a fixed revision and verified by SHA-256. Models you downloaded or added yourself can be deleted, except the one in use. `--model` and `IME_LLAMA_MODEL` take precedence and lock the choice.
- **Input test**: the input box at the bottom of the window is an ordinary text field for checking that the selected input method works. Sent messages appear above and can be deleted one by one or all at once; they disappear when the window closes. Input is recorded as usual by default. Checking "Don't record while testing" marks the box as a sensitive field, so input is neither written to the history nor sent to the language model.

A forgotten word can be learned again if you later compose it the same way.

The personal words page needs the daemon to be running without `--no-history`; the language model page needs it running without `--no-llm`.

## Configuration

Daemon options (`senti-ime-daemon --help`):

| Option | Description |
|---|---|
| `--lexicon FILE` | Chinese lexicon |
| `--bigram FILE` | Corpus word-pair bonuses (optional; without it only your own word pairs are used) |
| `--unigram FILE` | Corpus frequency corrections (optional; without it the lexicon frequencies are used as they are) |
| `--english FILE` | English word list |
| `--model FILE` | GGUF language model (or the environment variable `IME_LLAMA_MODEL`). Set `IME_LLAMA_LOG` to any value to show llama.cpp's log, which is silent by default |
| `--llm-threads N` | Threads used by the language model |
| `--gpu-layers N` | Model layers placed on the GPU (Vulkan builds; all by default, `0` for CPU only). Without a usable GPU the model runs on the CPU |
| `--llm-idle SECS` | Unload the language model after this many idle seconds to free memory; it reloads in the background when typing resumes (default `300`, `0` keeps it loaded) |
| `--endpoint PATH` | IPC address |
| `--no-llm` | Disable the language model |
| `--no-history` | Disable input history |
| `--no-harden` | Keep core dumps and ptrace enabled (for debugging) |

To change the systemd service arguments, run `systemctl --user edit senti-ime-daemon`.

### Settings file

The typo tolerance switches can be changed in the fcitx5 configuration tool (Senti 注音 → Configure), which writes `~/.config/senti-ime/config`. The file can also be edited by hand:

```
wrong_tones = on      # accept a syllable typed with the wrong tone
typo_fixing = off     # adjacent-key slips and one extra or missing key
```

The values above are the defaults. The daemon notices a changed file the next time a text field gets focus, so no restart is needed. Lines starting with `#` are comments (saving from the configuration tool rewrites the file without them). A line the daemon cannot understand is ignored and reported in a notification.

### Word weights

To reorder candidates without touching the lexicon, list words in `~/.config/senti-ime/weights.tsv`, one per line, as a word and a multiplier on its frequency:

```
哼    5      # rank 哼 above 亨
亨    0.2
```

A multiplier above 1 moves the word up, below 1 moves it down; it applies to every reading of that word, on top of what the daemon learns from your input. The daemon re-reads the file the next time a text field gets focus. Lines it cannot understand are ignored and reported in the log.

### Notifications

The daemon sends a desktop notification (through fcitx5) when something needs your attention: only the sample lexicon is installed, the input history is disabled because the key could not be obtained, or the settings file has a problem. The first time the daemon runs it also shows a short list of the main keys. Nothing is shown in password fields or terminals.

### Data file locations

The daemon looks for these files in `~/.local/share/senti-ime/` and then `/usr/share/senti-ime/`; the user directory wins:

| File | Content | If missing |
|---|---|---|
| `lexicon.tsv` | Chinese lexicon: `word<TAB>zhuyin<TAB>frequency` | Built-in sample (a few dozen words) |
| `english.txt` | English word list: one word per line, optional `<TAB>frequency` | Built-in sample (a few dozen words) |
| `bigram.tsv` | Corpus word-pair bonuses: `previous<TAB>next<TAB>bonus`, where `。` stands for the start or end of a sentence | Not used |
| `unigram.tsv` | Corpus frequency corrections: `word<TAB>bonus` | Not used |
| `models/model.gguf` | Language model (unless another one is chosen in the manager) | Language model disabled |

See `data/zh/lexicon.sample.tsv` and `data/en/words.sample.txt` for the formats.

### History key

The input history (`~/.local/share/senti-ime/history.log`) is encrypted with ChaCha20-Poly1305. The key is created automatically on first run in `~/.config/senti-ime/keys/` (mode 0600); there is nothing to set up.

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check

IME_LLAMA_MODEL=$PWD/dist/arch/senti-ime-v2-0.26B-Q4_K_M-4bc4ea9.gguf \
  cargo test --release -p ime-predictor --features llama -- --ignored --test-threads=1

IME_LEXICON=~/.local/share/senti-ime/lexicon.tsv cargo run -p ime-cli -- nbest 3 su3cl3

IME_LEXICON=~/.local/share/senti-ime/lexicon.tsv IME_ENGLISH=~/.local/share/senti-ime/english.txt \
  cargo run --release -p ime-cli -- eval eval/homophones.tsv
```

`ime-cli` reads `IME_LEXICON`, `IME_ENGLISH`, `IME_BIGRAM` (corpus word-pair bonuses, optional) and `IME_UNIGRAM` (corpus frequency corrections, optional) for the data files, `IME_LLAMA_MODEL` for `--llm`, and `IME_LLAMA_LOG` to show llama.cpp's log. `IME_SWITCH_MARGIN`, `IME_COST_WEIGHT` and `IME_GHOST_MIN_PROB` override the model thresholds for tuning (see `ime-cli --help`).

The eval files are `keys<TAB>expected text[<TAB>text before the cursor]`. `eval/cases.tsv` and `eval/homophones.tsv` only hold cases that pass and guard against regressions; `eval/hard.tsv` lists everyday sentences the decoder alone still gets wrong, to track progress. Add `--llm` to run the cases through the full input engine with the language model:

```sh
IME_LEXICON=/usr/share/senti-ime/lexicon.tsv IME_ENGLISH=/usr/share/senti-ime/english.txt \
IME_LLAMA_MODEL=/usr/share/senti-ime/models/model.gguf \
  cargo run --release -p ime-cli --features vulkan -- eval --llm eval/hard.tsv
```

`replay` measures accuracy on your own typing. It decrypts your local input history, turns each committed sentence back into Dachen keys using the lexicon's readings, types it again and prints only totals. With `--llm` it also counts how many sentences the language model fixed or broke. `--show` additionally prints the sentences it got wrong, to the terminal only. History only keeps Chinese words, so text around English and punctuation is joined together.

```sh
IME_LEXICON=/usr/share/senti-ime/lexicon.tsv IME_ENGLISH=/usr/share/senti-ime/english.txt \
IME_LLAMA_MODEL=/usr/share/senti-ime/models/model.gguf \
  cargo run --release -p ime-cli --features vulkan -- replay --llm
```

| Crate | Content |
|---|---|
| `ime-protocol` | Wire protocol between the daemon and the input method shells |
| `ime-core` | Zhuyin parsing, mixed-language segmentation, sentence decoding, input engine |
| `ime-predictor` | Language model scoring and ghost-text prediction (the `llama` feature enables llama.cpp, `vulkan` adds GPU support) |
| `ime-history` | Encrypted input history and personal word frequencies |
| `ime-platform` | Paths, IPC, key storage |
| `ime-daemon` | Background service |
| `ime-client-ffi` | C ABI used by the input method shells |
| `ime-cli` | Command-line tool: decode, list candidates, run the eval set |
| `shells/fcitx5` | fcitx5 addon (C++) |
| `shells/manager` | Personal dictionary and input test window (Qt 6/QML) |

### Releases

Pushing a tag `v<version>` that matches `pkgver` in `dist/arch/PKGBUILD` makes the `release` workflow build the package in an Arch Linux container and publish it with its checksum as a GitHub release:

```sh
git tag v0.3.0
git push origin v0.3.0
```

Running the workflow by hand from the Actions page builds the package without publishing it and keeps it as a workflow artifact. The corpus tables are not in the repository; the PKGBUILD downloads them from the releases `data-bigram-<hash>` and `data-unigram-<hash>`. `ime-cli ngram` builds both from a corpus.

## License

The code is released under the MIT license, see [LICENSE](LICENSE). The full list of third-party licenses is in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).

Data used in addition:

- The Chinese lexicon is converted from [libchewing-data](https://github.com/chewing/libchewing-data), LGPL-2.1-or-later, Copyright (c) libchewing Core Team. It is not compiled into the program and is downloaded only at install or packaging time.
- The English word list is converted from [FrequencyWords](https://github.com/hermitdave/FrequencyWords), CC-BY-SA-4.0, Copyright (c) Hermit Dave. It is likewise downloaded only at install or packaging time.
- The language model [senti-ime-v2-0.26B](https://huggingface.co/baihufox/senti-ime-v2-0.26B), CC-BY-NC-SA-4.0 (non-commercial use only). It is trained from scratch and is not derived from Qwen weights.
