use crate::{LanguageModel, drop_partial_word, trim_prediction};
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::LlamaModel as Model;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::token::LlamaToken;
use llama_cpp_2::{LlamaBackendDeviceType, list_llama_ggml_backend_devices};
use std::mem::ManuallyDrop;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::OnceLock;

pub type LoadError = Box<dyn std::error::Error + Send + Sync>;

const MIN_CTX: u32 = 64;
const TOKENS_PER_CHAR: usize = 4;
const UBATCH: u32 = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlamaConfig {
    pub model_path: PathBuf,
    pub n_ctx: u32,
    pub n_threads: i32,
    pub n_gpu_layers: u32,
}

impl LlamaConfig {
    pub fn new(model_path: impl Into<PathBuf>) -> Self {
        LlamaConfig {
            model_path: model_path.into(),
            n_ctx: 512,
            n_threads: 2,
            n_gpu_layers: if cfg!(feature = "vulkan") {
                u32::MAX
            } else {
                0
            },
        }
    }
}

fn backend() -> Result<&'static LlamaBackend, LoadError> {
    static BACKEND: OnceLock<Result<LlamaBackend, String>> = OnceLock::new();
    BACKEND
        .get_or_init(|| {
            let mut b = LlamaBackend::init().map_err(|e| e.to_string())?;
            if std::env::var_os("IME_LLAMA_LOG").is_none() {
                b.void_logs();
            }
            Ok(b)
        })
        .as_ref()
        .map_err(|e| e.clone().into())
}

fn gpu_name() -> Option<String> {
    list_llama_ggml_backend_devices()
        .into_iter()
        .find(|d| {
            matches!(
                d.device_type,
                LlamaBackendDeviceType::Gpu | LlamaBackendDeviceType::IntegratedGpu
            )
        })
        .map(|d| d.description)
}

fn log_prob(logits: &[f32], token: LlamaToken) -> Option<f32> {
    let target = *logits.get(usize::try_from(token.0).ok()?)?;
    let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum: f32 = logits.iter().map(|l| (l - max).exp()).sum();
    let lp = target - max - sum.ln();
    lp.is_finite().then_some(lp)
}

fn argmax(logits: &[f32]) -> Option<LlamaToken> {
    let (i, _) = logits
        .iter()
        .enumerate()
        .filter(|(_, l)| l.is_finite())
        .max_by(|a, b| a.1.total_cmp(b.1))?;
    Some(LlamaToken(i32::try_from(i).ok()?))
}

fn common_prefix(a: &[LlamaToken], b: &[LlamaToken]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

fn valid_utf8(bytes: &[u8]) -> &str {
    match std::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or_default(),
    }
}

const MAIN: i32 = 0;
const SCRATCH: i32 = 1;
const MAX_BRANCHES: usize = 8;

pub struct LlamaModel {
    ctx: ManuallyDrop<LlamaContext<'static>>,
    model: ManuallyDrop<Box<Model>>,
    cached: Vec<LlamaToken>,
    last_logits: Vec<f32>,
    n_ctx: usize,
    device: String,
}

impl LlamaModel {
    pub fn load(cfg: &LlamaConfig) -> Result<Self, LoadError> {
        if !cfg.model_path.is_file() {
            return Err(format!("找不到模型檔：{}", cfg.model_path.display()).into());
        }
        let backend = backend()?;
        let gpu = gpu_name().filter(|_| cfg.n_gpu_layers > 0);
        let layers = if gpu.is_some() { cfg.n_gpu_layers } else { 0 };
        let params = LlamaModelParams::default()
            .with_n_gpu_layers(layers)
            .with_use_mmap(gpu.is_none());
        let model = Box::new(Model::load_from_file(backend, &cfg.model_path, &params)?);

        let n_ctx = cfg.n_ctx.max(MIN_CTX);
        let threads = cfg.n_threads.max(1);
        let ctx_params = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(n_ctx))
            .with_n_batch(n_ctx)
            .with_n_ubatch(UBATCH.min(n_ctx))
            .with_n_seq_max(1 + MAX_BRANCHES as u32)
            .with_n_threads(threads)
            .with_n_threads_batch(threads);
        let ctx = model.new_context(backend, ctx_params)?;
        // SAFETY: `ctx` 借用 `*model`；Box 的內容不會移動，`Drop` 先釋放 ctx 再釋放 model，
        // 而且 model 之後不會再被取得可變參考。
        let ctx: LlamaContext<'static> = unsafe { std::mem::transmute(ctx) };

        Ok(LlamaModel {
            ctx: ManuallyDrop::new(ctx),
            model: ManuallyDrop::new(model),
            cached: Vec::new(),
            last_logits: Vec::new(),
            n_ctx: n_ctx as usize,
            device: gpu.unwrap_or_else(|| "CPU".into()),
        })
    }

    pub fn device(&self) -> &str {
        &self.device
    }

    fn prefix_tokens(&self, text: &str) -> Option<Vec<LlamaToken>> {
        let vocab = self.model.vocab();
        let mut tokens = vocab.tokenize(text.as_bytes(), true, false);
        if tokens.is_empty() {
            let bos = vocab.bos();
            if bos.0 < 0 {
                return None;
            }
            tokens.push(bos);
        }
        Some(tokens)
    }

    fn reset(&mut self) {
        self.ctx.clear_kv_cache();
        self.cached.clear();
        self.last_logits.clear();
    }

    fn clear_seq(&mut self, seq: i32) -> bool {
        u32::try_from(seq)
            .ok()
            .and_then(|s| self.ctx.clear_kv_cache_seq(Some(s), None, None).ok())
            .unwrap_or(false)
    }

    fn decode(
        &mut self,
        seq: i32,
        start: usize,
        tokens: &[LlamaToken],
        logits: impl Fn(usize) -> bool,
    ) -> Option<()> {
        if tokens.is_empty() || start + tokens.len() > self.n_ctx {
            return None;
        }
        let mut batch = LlamaBatch::new(tokens.len(), 1);
        for (i, &tok) in tokens.iter().enumerate() {
            batch
                .add(tok, i32::try_from(start + i).ok()?, &[seq], logits(i))
                .ok()?;
        }
        if self.ctx.decode(&mut batch).is_err() {
            self.reset();
            return None;
        }
        Some(())
    }

    fn sync_main(&mut self, tokens: &[LlamaToken]) -> Option<()> {
        if tokens.is_empty() || tokens.len() > self.n_ctx {
            return None;
        }
        if self.cached == tokens && !self.last_logits.is_empty() {
            return Some(());
        }
        let mut keep = common_prefix(&self.cached, tokens).min(tokens.len() - 1);
        if keep < self.cached.len() {
            let truncated = u32::try_from(keep)
                .ok()
                .and_then(|p| self.ctx.kv_cache_seq_rm(MAIN, Some(p), None).ok())
                .is_some();
            if !truncated {
                if !self.clear_seq(MAIN) {
                    self.reset();
                }
                keep = 0;
            }
        }
        self.cached.truncate(keep);
        self.last_logits.clear();

        let rest = &tokens[keep..];
        let last = rest.len() - 1;
        self.decode(MAIN, keep, rest, |i| i == last)?;
        self.last_logits = self.ctx.get_logits_ith(i32::try_from(last).ok()?).to_vec();
        self.cached = tokens.to_vec();
        Some(())
    }

    fn score_group(
        &mut self,
        start: usize,
        group: &[usize],
        tails: &[Vec<LlamaToken>],
        scores: &mut [f32],
    ) -> Option<()> {
        let total: usize = group.iter().map(|&i| tails[i].len() - 1).sum();
        let mut batch = LlamaBatch::new(total, 1);
        let mut offsets = Vec::with_capacity(group.len());
        for (b, &i) in group.iter().enumerate() {
            let seq = SCRATCH + b as i32;
            self.clear_seq(seq);
            self.ctx.copy_kv_cache_seq(MAIN, seq, None, None).ok()?;
            offsets.push(batch.n_tokens());
            for (k, &tok) in tails[i][..tails[i].len() - 1].iter().enumerate() {
                batch
                    .add(tok, i32::try_from(start + k).ok()?, &[seq], true)
                    .ok()?;
            }
        }
        if self.ctx.decode(&mut batch).is_err() {
            self.reset();
            return None;
        }
        for (&i, &offset) in group.iter().zip(&offsets) {
            for (k, &tok) in tails[i][1..].iter().enumerate() {
                let idx = offset + i32::try_from(k).ok()?;
                scores[i] += log_prob(self.ctx.get_logits_ith(idx), tok)?;
            }
        }
        Some(())
    }

    fn branch(&mut self) -> Option<()> {
        self.clear_seq(SCRATCH);
        self.ctx.copy_kv_cache_seq(MAIN, SCRATCH, None, None).ok()
    }
}

impl LanguageModel for LlamaModel {
    fn score(&mut self, context: &str, candidates: &[String]) -> Option<Vec<f32>> {
        let prefix = self.prefix_tokens(context)?;
        self.sync_main(&prefix)?;
        let start = prefix.len();
        let tails: Vec<Vec<LlamaToken>> = candidates
            .iter()
            .map(|c| self.model.vocab().tokenize(c.as_bytes(), false, false))
            .collect();
        let mut scores = Vec::with_capacity(tails.len());
        for tail in &tails {
            scores.push(match tail.first() {
                Some(&first) => log_prob(&self.last_logits, first)?,
                None => 0.0,
            });
        }

        let pending: Vec<usize> = (0..tails.len()).filter(|&i| tails[i].len() > 1).collect();
        let budget = self.n_ctx.saturating_sub(start);
        let mut rest = pending.as_slice();
        while !rest.is_empty() {
            let mut used = 0;
            let take = rest
                .iter()
                .take(MAX_BRANCHES)
                .take_while(|&&i| {
                    used += tails[i].len() - 1;
                    used <= budget
                })
                .count();
            if take == 0 {
                return None;
            }
            let (group, tail_rest) = rest.split_at(take);
            rest = tail_rest;
            let ok = self.score_group(start, group, &tails, &mut scores);
            for b in 0..group.len() {
                self.clear_seq(SCRATCH + b as i32);
            }
            ok?;
        }
        Some(scores)
    }

    fn warm_up(&mut self) {
        let cands = ["你好".to_string(), "妳好".to_string()];
        self.score("今天", &cands);
        self.predict("今天天氣", 2, 0.0, &|| false);
    }

    fn predict(
        &mut self,
        text: &str,
        max_chars: usize,
        min_prob: f32,
        stop: &dyn Fn() -> bool,
    ) -> Option<String> {
        if max_chars == 0 {
            return None;
        }
        let tokens = self.prefix_tokens(text)?;
        let common = common_prefix(&self.cached, &tokens);
        let mut logits =
            if common > 0 && common == self.cached.len() && !self.last_logits.is_empty() {
                self.branch()?;
                match &tokens[common..] {
                    [] => self.last_logits.clone(),
                    rest => {
                        let last = rest.len() - 1;
                        self.decode(SCRATCH, common, rest, |i| i == last)?;
                        self.ctx.get_logits_ith(i32::try_from(last).ok()?).to_vec()
                    }
                }
            } else {
                self.clear_seq(SCRATCH);
                let last = tokens.len() - 1;
                self.decode(SCRATCH, 0, &tokens, |i| i == last)?;
                self.ctx.get_logits_ith(i32::try_from(last).ok()?).to_vec()
            };

        let floor = min_prob.ln();
        let mut confidence = 0.0f32;
        let mut bytes = Vec::new();
        let mut out = String::new();
        for pos in (tokens.len()..).take(max_chars * TOKENS_PER_CHAR) {
            if stop() {
                return None;
            }
            let Some(tok) = argmax(&logits) else {
                break;
            };
            let vocab = self.model.vocab();
            if vocab.is_eog(tok) || vocab.is_control(tok) {
                break;
            }
            confidence += log_prob(&logits, tok).unwrap_or(f32::NEG_INFINITY);
            let piece = vocab.token_to_piece(tok, false, None);
            if confidence < floor {
                if piece.first().is_some_and(|b| b.is_ascii_alphanumeric()) {
                    drop_partial_word(&mut out);
                }
                break;
            }
            bytes.extend(piece);
            let text = valid_utf8(&bytes);
            let trimmed = trim_prediction(text, max_chars);
            if trimmed.as_deref() != Some(text) && !text.trim().is_empty() {
                out = trimmed.unwrap_or_default();
                break;
            }
            out = text.to_string();
            if self.decode(SCRATCH, pos, &[tok], |_| true).is_none() {
                break;
            }
            logits = self.ctx.get_logits_ith(0).to_vec();
        }
        self.clear_seq(SCRATCH);
        (!out.trim().is_empty()).then_some(out)
    }

    fn name(&self) -> &str {
        "llama.cpp"
    }
}

impl Drop for LlamaModel {
    fn drop(&mut self) {
        // SAFETY: ctx 借用 model，必須先釋放；兩者都只在這裡釋放一次。
        unsafe {
            ManuallyDrop::drop(&mut self.ctx);
            ManuallyDrop::drop(&mut self.model);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_prob_is_a_normalized_log_softmax() {
        let logits = [1.0f32, 2.0, 3.0];
        let total: f32 = (0..3)
            .map(|i| log_prob(&logits, LlamaToken(i)).unwrap().exp())
            .sum();
        assert!((total - 1.0).abs() < 1e-5);
        assert!(
            log_prob(&logits, LlamaToken(2)).unwrap() > log_prob(&logits, LlamaToken(0)).unwrap()
        );
        assert_eq!(log_prob(&logits, LlamaToken(3)), None);
        assert_eq!(log_prob(&logits, LlamaToken(-1)), None);
    }

    #[test]
    fn argmax_skips_non_finite_logits() {
        assert_eq!(argmax(&[0.0, f32::NAN, 1.0]), Some(LlamaToken(2)));
        assert_eq!(argmax(&[f32::NAN]), None);
        assert_eq!(argmax(&[]), None);
    }

    #[test]
    fn partial_utf8_is_held_back() {
        let bytes = "你好".as_bytes();
        assert_eq!(valid_utf8(&bytes[..4]), "你");
        assert_eq!(valid_utf8(bytes), "你好");
    }

    #[test]
    fn missing_model_file_is_an_error() {
        let err = LlamaModel::load(&LlamaConfig::new("/nonexistent/model.gguf"))
            .err()
            .unwrap();
        assert!(err.to_string().contains("找不到模型檔"));
    }

    fn real_model() -> LlamaModel {
        let path = std::env::var_os("IME_LLAMA_MODEL").expect("請設定 IME_LLAMA_MODEL");
        LlamaModel::load(&LlamaConfig::new(path)).unwrap()
    }

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.05)
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    #[ignore = "需要 IME_LLAMA_MODEL 指向 GGUF 模型檔"]
    fn real_model_prefers_natural_text() {
        let mut m = real_model();
        let cases = [
            ("", ["今天天氣很好", "今天天汽很好"]),
            ("我想要", ["喝一杯咖啡", "喝一杯咖非"]),
            ("這個問題", ["很難回答", "很男回答"]),
        ];
        for (ctx, cands) in cases {
            let s = m.score(ctx, &strings(&cands)).unwrap();
            assert!(s[0] > s[1], "{ctx}{:?} → {s:?}", cands);
        }
    }

    #[test]
    #[ignore = "需要 IME_LLAMA_MODEL 指向 GGUF 模型檔"]
    fn cached_scores_match_fresh_scores() {
        let ctx = "昨天下了一整天的雨，";
        let cands = strings(&["今天天氣很好", "今天天汽很好", "今天天氣"]);
        let mut fresh = real_model();
        let want = fresh.score(ctx, &cands).unwrap();

        let mut m = real_model();
        m.score("完全不同的前文", &cands).unwrap();
        assert!(close(&m.score(ctx, &cands).unwrap(), &want));
        m.predict(&format!("{ctx}今天天氣很好"), 6, 0.0, &|| false);
        assert!(close(&m.score(ctx, &cands).unwrap(), &want));
        m.score(&format!("{ctx}今天"), &cands).unwrap();
        assert!(close(&m.score(ctx, &cands).unwrap(), &want));
    }

    #[test]
    #[ignore = "需要 IME_LLAMA_MODEL 指向 GGUF 模型檔"]
    fn real_model_predicts_short_continuations() {
        let mut m = real_model();
        let g = m.predict("今天天氣很好，我們一起去", 6, 0.0, &|| false);
        assert!(g.as_ref().is_some_and(|g| g.chars().count() <= 6), "{g:?}");
        println!("ghost = {g:?}");
    }

    #[test]
    #[ignore = "需要 IME_LLAMA_MODEL 指向 GGUF 模型檔"]
    fn real_model_drops_low_confidence_predictions() {
        let mut m = real_model();
        let loose = m.predict("這個", 8, 0.0, &|| false);
        assert!(loose.is_some());
        assert_eq!(m.predict("這個", 8, 0.3, &|| false), None);
        let strict = m.predict("新年快", 8, 0.3, &|| false);
        assert!(strict.is_some(), "{strict:?}");
    }

    #[test]
    #[ignore = "需要 IME_LLAMA_MODEL 指向 GGUF 模型檔"]
    fn real_model_fixes_english_word_choice_in_context() {
        let mut p =
            crate::Predictor::new(Box::new(real_model()), crate::PredictorConfig::default());
        let cases: &[(&[&str], Option<usize>)] = &[
            (
                &[
                    "I go to school yesterday",
                    "I went to school yesterday",
                    "I going to school yesterday",
                ],
                Some(1),
            ),
            (
                &["their is a cat", "there is a cat", "they're is a cat"],
                Some(1),
            ),
            (&["He is taller then me", "He is taller than me"], Some(1)),
            (
                &[
                    "I went to school yesterday",
                    "I go to school yesterday",
                    "I going to school yesterday",
                ],
                None,
            ),
            (&["I love you", "I loved you", "I loves you"], None),
        ];
        for (cands, want) in cases {
            let job = ime_core::llm::LlmJob {
                ctx: 1,
                generation: 1,
                context: String::new(),
                candidates: strings(cands),
                costs: vec![],
                want_prediction: false,
            };
            assert_eq!(p.run(&job).best, *want, "{cands:?}");
        }
    }

    #[test]
    #[ignore = "需要 IME_LLAMA_MODEL 指向 GGUF 模型檔"]
    fn real_model_latency() {
        use std::time::Instant;
        let mut m = real_model();
        let ctx = "我們明天下午要開會討論新產品的設計，";
        let cands = strings(&[
            "請大家準時參加",
            "請大家準時參家",
            "清大家準時參加",
            "請大家準時參",
        ]);
        let t = Instant::now();
        m.score(ctx, &cands).unwrap();
        let cold = t.elapsed();
        let t = Instant::now();
        m.score(ctx, &cands).unwrap();
        let warm = t.elapsed();
        let t = Instant::now();
        let g = m.predict(&format!("{ctx}請大家準時參加"), 8, 0.0, &|| false);
        let pred = t.elapsed();
        println!("score 冷 {cold:?}，熱 {warm:?}；predict {pred:?} → {g:?}");
    }
}
