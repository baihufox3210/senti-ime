# 語言模型基準測試

評估 `ime-predictor` 實際使用的兩個功能，使用正式的 `Predictor` 路徑（含切換門檻與幽靈文字門檻），不另寫評分邏輯。

| 檔案 | 內容 |
|---|---|
| `rerank.txt` | 候選重排，100 題，格式 `編號 ## 類別 ## 前文 ## 候選1\|候選2… ## 正解索引`。候選1 是輸入法預設第一名。 |
| `ghost.txt` | 幽靈文字續寫，100 題，格式 `編號 ## 類別 ## 前文 ## 參考續寫`。 |
| `heldout.txt` | 留存語料，35 段，用來算困惑度，不與上面兩個檔案重疊。 |
| `run.sh` | 執行 `lm_bench` 並算困惑度，結果寫入 `results/`。 |
| `results/` | 各模型的摘要 JSON、明細 TSV 與文字報告（執行時產生，已加入 .gitignore）。 |

## 指標

候選重排：
- 原始 argmax 準確率：不套切換門檻的最高分候選是否為正解。
- 正式路徑準確率：`Predictor::run` 的結果，需超過預設第一名 2.0 nats 才切換。
- 誤切換率：正解是預設第一名時，錯誤切換的比例（越低越好）。
- 正確修正率：預設第一名錯誤時，正確切換的比例。

幽靈文字（門檻 min_prob 0.3，最多 8 字）：
- 覆蓋率：模型有給出提示的比例。
- 首字吻合：有提示的題目中，首字與參考相同的比例。
- 前 2 字吻合：全部題目中，前 2 字與參考相同的比例。

困惑度：`llama-perplexity -c 128`，越低越好。

## 已知限制

- 題目與留存語料皆由作者撰寫，風格偏向台灣繁體書面語，與 `senti-ime` 的訓練語料風格相近，因此會偏袒微調模型。
- 幽靈文字只有一個參考續寫，同一前文可能有多種合理續寫，所以前 2 字吻合率是下限。
- 候選重排的 100 題以人工判斷為正解，未經母語者逐題校對。

## 執行

```sh
eval/lm/run.sh senti-ime-0.8B /path/to/senti-ime-0.8B-Q8_0.gguf
eval/lm/run.sh Qwen3.5-0.8B data/models/Qwen3.5-0.8B-Q8_0.gguf
```

## GGUF 相容層

`baihufox/senti-ime-0.8B-GGUF` 的 metadata 與權重不一致：`qwen35.block_count = 25` 且 `nextn_predict_layers = 1`，但檔案沒有第 25 個區塊（`blk.24`）的權重；`recurrent_layers` 陣列也是 25 筆。內建 llama.cpp（`llama-cpp-2 0.1.161`）會因此拒絕載入。

`ime-predictor` 的 `gguf_compat` 模組在載入前檢查這種情況（`nextn_predict_layers > 0` 但 MTP 區塊的權重不存在），並在 `$XDG_CACHE_HOME/senti-ime/gguf-compat/`（預設 `~/.cache/senti-ime/gguf-compat/`）產生修正副本：

- `block_count` 改為 24，`nextn_predict_layers` 改為 0（同長度的原地改寫）。
- `attention.recurrent_layers` 改名為 `attention.recurrent_ignore`，載入器改用 `full_attention_interval` 推導層型態；修正前會先驗證陣列與推導結果一致，不一致則拒絕。
- 權重與張量偏移不變，原始檔不會被修改。

修正副本只有 7 個位元組與原檔不同。使用修正副本與使用手動修補的副本，基準測試的逐題輸出完全相同。
