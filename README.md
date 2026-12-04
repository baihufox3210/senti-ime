<img src="shells/fcitx5/icons/hicolor/scalable/apps/senti-ime.svg" alt="senti-ime" width="96">

# senti-ime

在 fcitx5 上執行的中英混打注音輸入法（大千鍵盤）。不用切換輸入法，中文和英文可以直接混著打，選字由本機的小型語言模型輔助，**所有資料都留在自己的電腦上，不連網路**。

## 特色

- **中英混打**：例如輸入 `hello su3cl3` 會得到「hello 你好」，系統會自動判斷哪些按鍵是英文單字、哪些是注音。
- **整句選字**：依據詞頻與前後文挑選最通順的句子，選過的字會一直保留。
- **語言模型輔助**（可選）：用 llama.cpp 在本機執行 GGUF 模型，幫忙修正選字，並在游標後面以灰字提示接下來可能要打的內容；只有模型夠有把握時才會出現提示。
- **英文選字**：內建約 4.7 萬字、帶詞頻的英文字表。在英文單字上按 `↓` 會列出拼字修正（teh → the）、詞形變化（go → went）和單字補完（hel → hello）。
- **依前後文挑英文用字**：打完的英文單字會交給語言模型依前後文判斷，自動修正詞形與易混淆字，例如「I go to school yesterday」→ went、「their is a cat」→ there；按 Backspace 可以還原。句首與 `i` 會自動大寫。
- **全形標點**：比照 Microsoft 注音，用 `Ctrl`（需要 Shift 的符號用 `Ctrl` `Shift`）加符號鍵輸入；一般符號鍵維持半形。
- **打錯也能出字**：聲調打錯、相近音（ㄓ／ㄗ、ㄣ／ㄥ… 見 `data/zh/fuzzy.txt`）、鍵盤上按錯相鄰鍵或多按、少按一個鍵，都會自動找出最可能的字；打對的讀音永遠優先。
- **個人化**：依照你選過的詞調整排序，記住你常接在一起的詞（例如「他」後面常接「在」），並自動學會你自己選字組成的新詞（例如人名）。輸入紀錄會先加密才存到硬碟，密碼欄、終端機與密碼管理程式中的輸入一律不記錄，紀錄保留 180 天。

## 安裝

### Arch Linux（建議）

```sh
git clone https://github.com/baihufox3210/senti-ime.git
cd senti-ime/dist/arch
makepkg -si
systemctl --user enable --now senti-ime-daemon
```

接著在 fcitx5 設定中加入「Senti 注音」輸入法。

套件內容：daemon（含 llama.cpp）、fcitx5 外掛、systemd 使用者服務、新酷音詞庫與英文字表（建置時從 libchewing-data 與 FrequencyWords 下載並轉換）、語言模型 Qwen3.5-0.8B Q8_0（約 800 MB）。所有下載都固定版本並驗證 SHA-256。

### 手動安裝

需要：Rust（stable）、CMake、clang、fcitx5 開發檔、Qt 6.5 以上（Qt Quick Controls，僅個人詞庫管理視窗需要）、Python 3。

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

語言模型要另外放到 `~/.local/share/senti-ime/models/model.gguf`。請使用 [unsloth/Qwen3.5-0.8B-GGUF](https://huggingface.co/unsloth/Qwen3.5-0.8B-GGUF) 的 `Qwen3.5-0.8B-Q8_0.gguf`：ggml-org 版本把 `ssm_alpha`／`ssm_beta` 合併成同一個張量，目前內建的 llama.cpp 無法載入。沒有模型時仍可正常輸入，只是少了模型輔助。

## 使用方式

| 按鍵 | 作用 |
|---|---|
| 注音鍵（大千） | 打注音；按下聲調鍵後，該音節轉成中文 |
| 大寫字母 | 強制當成英文 |
| `Tab` | 把游標前面的詞在中文和英文之間切換；在標點後面按則切換全形／半形 |
| `↓` | 開啟候選字（中文或英文）：游標在最後面時選游標前面的詞，在其他位置時選游標後面的詞；用 `1`–`9`、空白鍵或 `Enter` 選字，`PageUp`／`PageDown` 換頁 |
| `←` `→`（選字時） | 上一頁／下一頁，視窗頂端顯示「第 a/b 頁」；`↑` `↓` 逐一移動高亮 |
| `←` `→` `Home` `End` | 以音節為單位移動游標（未開啟選字時） |
| `→`（在最後面） | 接受灰色提示字 |
| `Backspace` `Delete` | 已轉成中文的字一次刪一個字；還在打的注音和英文一次刪一個按鍵 |
| `Enter` | 送出 |
| `Esc` | 清除整段輸入 |

全形標點（對照表在 `data/zh/punctuation.txt`）：

| 按鍵 | 輸出 | 按鍵 | 輸出 |
|---|---|---|---|
| `Ctrl` `,` | ， | `Ctrl` `Shift` `/` | ？ |
| `Ctrl` `.` | 。 | `Ctrl` `Shift` `1` | ！ |
| `Ctrl` `;` | ； | `Ctrl` `Shift` `;` | ： |
| `Ctrl` `'` | 、 | `Ctrl` `Shift` `[` `]` | 『 』 |
| `Ctrl` `[` `]` | 「 」 | `Ctrl` `Shift` `9` `0` | （ ） |
| `Ctrl` `/` | ／ | `Ctrl` `Shift` `,` `.` | 《 》 |
| | | `Ctrl` `Shift` `` ` `` | ～ |

組字區是空的時候直接送出標點，否則加進組字區，跟著整句一起送出。終端機裡的 `Ctrl` `[` 等同 Esc，所以會直接交給程式。fcitx5 的剪貼簿外掛預設使用 `Ctrl` `;`，要輸入「；」需要先在 fcitx5 設定裡更改它的觸發鍵。

## 個人詞庫管理

`senti-ime-manager` 是一個 Qt／QML 小視窗（自動跟隨系統的深色或淺色模式），透過 daemon 管理輸入法記住的內容：

- **個人詞彙**：列出自動學到與手動新增的詞。「忘記」會從輸入紀錄中移除這個詞的所有痕跡（學詞、選字、詞組搭配），立即生效；「清除所有已學到的詞」保留選字頻率與詞組搭配；「清除全部輸入紀錄」則全部清空。
- **新增詞彙**：輸入詞與注音（以空格分隔）；注音留空時，依詞庫自動填入每個字最常用的讀音。手動新增的詞不受 180 天保留期限影響，只能手動刪除。
- **輸入測試**：視窗底部的輸入框就是普通的文字欄位，用來確認目前選用的輸入法運作正常；送出的訊息會顯示在上方，可以單獨刪除或一次清除，關閉視窗就會消失。預設會照常記錄輸入；勾選「測試時不記錄」會把輸入框標示為敏感欄位，此時輸入不會寫入紀錄，也不會送給語言模型。

被「忘記」的詞如果之後又用同樣的方式選字組成，仍然會再次被自動學到。

視窗需要 daemon 正在執行，且 daemon 沒有加上 `--no-history`。

## 設定

daemon 的選項（`senti-ime-daemon --help`）：

| 選項 | 說明 |
|---|---|
| `--lexicon FILE` | 中文詞庫 |
| `--english FILE` | 英文字表 |
| `--model FILE` | GGUF 語言模型（也可用環境變數 `IME_LLAMA_MODEL`） |
| `--llm-threads N` | 語言模型使用的執行緒數 |
| `--no-llm` | 停用語言模型 |
| `--no-history` | 停用輸入紀錄 |
| `--key-store auto\|system\|file` | 紀錄金鑰的存放處，見下方說明 |

要修改 systemd 服務的參數，請執行 `systemctl --user edit senti-ime-daemon`。

### 資料檔位置

daemon 依序在 `~/.local/share/senti-ime/` 和 `/usr/share/senti-ime/` 尋找下列檔案，使用者目錄裡的優先：

| 檔案 | 內容 | 找不到時 |
|---|---|---|
| `lexicon.tsv` | 中文詞庫：`詞<TAB>注音<TAB>頻率` | 使用內建範例（只有幾十個詞） |
| `english.txt` | 英文字表：每行一個字，可加 `<TAB>頻率` | 使用內建範例（只有幾十個字） |
| `models/model.gguf` | 語言模型 | 停用語言模型 |

格式範例請參考 `data/zh/lexicon.sample.tsv` 與 `data/en/words.sample.txt`。

### 紀錄金鑰

輸入紀錄（`~/.local/share/senti-ime/history.log`）用 ChaCha20-Poly1305 加密，金鑰存放方式依 `--key-store` 決定：

- `auto`（預設）：如果已經有檔案金鑰就使用它；沒有的話使用系統金鑰庫（Secret Service，例如 KWallet、GNOME Keyring、KeePassXC）。系統金鑰庫無法使用、而且還沒有任何紀錄時，改把金鑰存在 `~/.config/senti-ime/keys/`（權限 0600）。如果已經有用系統金鑰庫加密的紀錄，則停用紀錄功能，不會另外產生新金鑰。
- `system`：只使用系統金鑰庫。
- `file`：只使用檔案金鑰。

## 開發

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check

IME_LLAMA_MODEL=$PWD/data/models/Qwen3.5-0.8B-Q8_0.gguf \
  cargo test --release -p ime-predictor --features llama -- --ignored --test-threads=1

IME_LEXICON=~/.local/share/senti-ime/lexicon.tsv cargo run -p ime-cli -- nbest 3 su3cl3
```

| crate | 內容 |
|---|---|
| `ime-protocol` | daemon 與輸入法外殼之間的通訊協定 |
| `ime-core` | 注音解析、中英斷詞、整句解碼、輸入引擎 |
| `ime-predictor` | 語言模型評分與提示字預測（`llama` feature 啟用 llama.cpp） |
| `ime-history` | 加密的輸入紀錄與個人詞頻 |
| `ime-platform` | 路徑、IPC、金鑰存放 |
| `ime-daemon` | 背景服務 |
| `ime-client-ffi` | 給輸入法外殼使用的 C ABI |
| `ime-cli` | 命令列工具：解碼、列出候選、跑評估集 |
| `shells/fcitx5` | fcitx5 外掛（C++） |
| `shells/manager` | 個人詞庫管理與輸入測試視窗（Qt 6／QML） |

## 授權

程式碼以 MIT 或 Apache-2.0 授權釋出，可擇一使用。

另外使用的資料：

- 中文詞庫轉換自 [libchewing-data](https://github.com/chewing/libchewing-data)，LGPL-2.1-or-later，Copyright (c) libchewing Core Team。詞庫不會編進程式，只在安裝或打包時下載。
- 英文字表轉換自 [FrequencyWords](https://github.com/hermitdave/FrequencyWords)，CC-BY-SA-4.0，Copyright (c) Hermit Dave。同樣只在安裝或打包時下載。
- 語言模型 [Qwen3.5-0.8B](https://huggingface.co/unsloth/Qwen3.5-0.8B-GGUF)，Apache-2.0。
