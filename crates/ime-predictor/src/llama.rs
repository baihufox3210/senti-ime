use crate::softmax::{log_sum_exp, max_and_log_sum_exp};
use crate::{LanguageModel, drop_partial_word, trim_prediction};
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::LlamaModel as Model;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::token::LlamaToken;
use llama_cpp_2::{LlamaBackendDeviceType, list_llama_ggml_backend_devices};
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::OnceLock;

pub type LoadError = Box<dyn std::error::Error + Send + Sync>;

const MIN_CTX: u32 = 64;
const TOKENS_PER_CHAR: usize = 4;
const UBATCH: u32 = 64;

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
            n_threads: 4,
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

fn log_prob_with(logits: &[f32], lse: f32, token: LlamaToken) -> Option<f32> {
    let lp = *logits.get(usize::try_from(token.0).ok()?)? - lse;
    lp.is_finite().then_some(lp)
}

/// log P(next token is any of `set`): used for the last token of a candidate, so a character that
/// usually merges with what follows (並 → 並不、並且) is not penalised for being typed on its own.
fn log_prob_set(logits: &[f32], lse: f32, set: &[LlamaToken]) -> Option<f32> {
    let vals: Vec<f32> = set
        .iter()
        .filter_map(|t| logits.get(usize::try_from(t.0).ok()?).copied())
        .collect();
    if vals.is_empty() {
        return None;
    }
    let lp = log_sum_exp(&vals) - lse;
    lp.is_finite().then_some(lp)
}

/// Tokens whose piece starts with `piece` (always includes the token itself when its piece is
/// non-empty). Pieces that are not complete UTF-8 are left alone.
fn tokens_with_prefix(pieces: &[Vec<u8>], piece: &[u8]) -> Vec<LlamaToken> {
    if piece.is_empty() || std::str::from_utf8(piece).is_err() {
        return Vec::new();
    }
    pieces
        .iter()
        .enumerate()
        .filter(|(_, p)| p.starts_with(piece))
        .filter_map(|(i, _)| i32::try_from(i).ok().map(LlamaToken))
        .collect()
}

fn top(logits: &[f32]) -> Option<(LlamaToken, f32)> {
    let (max, lse) = max_and_log_sum_exp(logits);
    let i = logits.iter().position(|&l| l == max)?;
    let lp = max - lse;
    Some((LlamaToken(i32::try_from(i).ok()?), lp))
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

struct Group {
    seq: i32,
    depth: usize,
    members: Vec<usize>,
}

fn split_by_token(items: &[usize], key: impl Fn(usize) -> Option<LlamaToken>) -> Vec<Vec<usize>> {
    let mut out: Vec<(LlamaToken, Vec<usize>)> = Vec::new();
    for &i in items {
        let Some(tok) = key(i) else { continue };
        match out.iter_mut().find(|(t, _)| *t == tok) {
            Some((_, v)) => v.push(i),
            None => out.push((tok, vec![i])),
        }
    }
    out.into_iter().map(|(_, v)| v).collect()
}

const MAIN: i32 = 0;
const SCRATCH: i32 = 1;
const MAX_BRANCHES: usize = 7;
const MAX_OUTPUTS: usize = 64;
const SMALL_BATCH: usize = 8;

pub struct LlamaModel {
    ctx: ManuallyDrop<LlamaContext<'static>>,
    model: ManuallyDrop<Box<Model>>,
    cached: Vec<LlamaToken>,
    last_logits: Vec<f32>,
    n_ctx: usize,
    on_gpu: bool,
    device: String,
    pieces: Vec<Vec<u8>>,
    prefix_sets: HashMap<LlamaToken, Vec<LlamaToken>>,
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
            .with_kv_unified(true)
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
            on_gpu: gpu.is_some(),
            device: gpu.unwrap_or_else(|| "CPU".into()),
            pieces: Vec::new(),
            prefix_sets: HashMap::new(),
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

    fn last_set(&mut self, tok: LlamaToken) -> Vec<LlamaToken> {
        if let Some(s) = self.prefix_sets.get(&tok) {
            return s.clone();
        }
        if self.pieces.is_empty() {
            let vocab = self.model.vocab();
            self.pieces = (0..vocab.n_tokens())
                .map(|i| {
                    let t = LlamaToken(i);
                    if vocab.is_control(t) || vocab.is_eog(t) {
                        Vec::new()
                    } else {
                        vocab.token_to_piece(t, false, None)
                    }
                })
                .collect();
        }
        let piece = usize::try_from(tok.0)
            .ok()
            .and_then(|i| self.pieces.get(i))
            .cloned()
            .unwrap_or_default();
        let mut set = tokens_with_prefix(&self.pieces, &piece);
        if set.is_empty() {
            set.push(tok);
        }
        self.prefix_sets.insert(tok, set.clone());
        set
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

    fn score_tree(
        &mut self,
        start: usize,
        items: &[usize],
        tails: &[Vec<LlamaToken>],
        sets: &[Vec<LlamaToken>],
        scores: &mut [f32],
    ) -> Option<()> {
        let path = |i: usize| &tails[i][..tails[i].len() - 1];
        let mut free: Vec<i32> = (0..MAX_BRANCHES as i32)
            .rev()
            .map(|b| SCRATCH + b)
            .collect();
        let mut groups: Vec<Group> = Vec::new();
        for members in split_by_token(items, |i| path(i).first().copied()) {
            let seq = free.pop()?;
            self.clear_seq(seq);
            self.ctx.copy_kv_cache_seq(MAIN, seq, None, None).ok()?;
            groups.push(Group {
                seq,
                depth: 0,
                members,
            });
        }
        while !groups.is_empty() {
            let share = (MAX_OUTPUTS / groups.len()).max(1);
            let runs: Vec<usize> = groups
                .iter()
                .map(|g| {
                    let first = &path(g.members[0])[g.depth..];
                    g.members[1..]
                        .iter()
                        .fold(first.len(), |n, &m| {
                            n.min(common_prefix(first, &path(m)[g.depth..]))
                        })
                        .min(share)
                })
                .collect();
            let mut batch = LlamaBatch::new(runs.iter().sum(), 1);
            let mut offsets = Vec::with_capacity(groups.len());
            for (g, &run) in groups.iter().zip(&runs) {
                offsets.push(batch.n_tokens());
                let toks = &path(g.members[0])[g.depth..g.depth + run];
                for (k, &tok) in toks.iter().enumerate() {
                    let pos = i32::try_from(start + g.depth + k).ok()?;
                    batch.add(tok, pos, &[g.seq], true).ok()?;
                }
            }
            if self.ctx.decode(&mut batch).is_err() {
                self.reset();
                return None;
            }
            let mut next = Vec::new();
            for ((g, &run), &offset) in groups.iter().zip(&runs).zip(&offsets) {
                for k in 0..run {
                    let logits = self.ctx.get_logits_ith(offset + i32::try_from(k).ok()?);
                    let lse = log_sum_exp(logits);
                    for &m in &g.members {
                        let next = g.depth + k + 1;
                        scores[m] += if next + 1 == tails[m].len() {
                            log_prob_set(logits, lse, &sets[m])?
                        } else {
                            log_prob_with(logits, lse, tails[m][next])?
                        };
                    }
                }
                let depth = g.depth + run;
                let mut seq = Some(g.seq);
                for members in split_by_token(&g.members, |i| path(i).get(depth).copied()) {
                    let child = match seq.take() {
                        Some(s) => s,
                        None => {
                            let s = free.pop()?;
                            self.clear_seq(s);
                            self.ctx.copy_kv_cache_seq(g.seq, s, None, None).ok()?;
                            s
                        }
                    };
                    next.push(Group {
                        seq: child,
                        depth,
                        members,
                    });
                }
                if let Some(s) = seq {
                    self.clear_seq(s);
                    free.push(s);
                }
            }
            groups = next;
        }
        Some(())
    }

    fn score_flat(
        &mut self,
        start: usize,
        items: &[usize],
        tails: &[Vec<LlamaToken>],
        sets: &[Vec<LlamaToken>],
        scores: &mut [f32],
    ) -> Option<()> {
        let path = |i: usize| &tails[i][..tails[i].len() - 1];
        let total: usize = items.iter().map(|&i| path(i).len()).sum();
        let mut batch = LlamaBatch::new(total, 1);
        let mut offsets = Vec::with_capacity(items.len());
        for (b, &i) in items.iter().enumerate() {
            let seq = SCRATCH + b as i32;
            self.clear_seq(seq);
            self.ctx.copy_kv_cache_seq(MAIN, seq, None, None).ok()?;
            offsets.push(batch.n_tokens());
            for (k, &tok) in path(i).iter().enumerate() {
                let pos = i32::try_from(start + k).ok()?;
                batch.add(tok, pos, &[seq], true).ok()?;
            }
        }
        if self.ctx.decode(&mut batch).is_err() {
            self.reset();
            return None;
        }
        for (&i, &offset) in items.iter().zip(&offsets) {
            for k in 0..path(i).len() {
                let logits = self.ctx.get_logits_ith(offset + i32::try_from(k).ok()?);
                let lse = log_sum_exp(logits);
                scores[i] += if k + 2 == tails[i].len() {
                    log_prob_set(logits, lse, &sets[i])?
                } else {
                    log_prob_with(logits, lse, tails[i][k + 1])?
                };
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
        // Left edge: tokenize context + candidate together and score from the first token that
        // differs from the context's own tokenization ("，並且" is one token, so "，" then "並" is
        // never seen in training). The shared part stays in the main sequence.
        let prefix = self.prefix_tokens(context)?;
        let joints: Vec<Vec<LlamaToken>> = candidates
            .iter()
            .map(|c| {
                if c.is_empty() {
                    return Some(prefix.clone());
                }
                let mut joint = self.prefix_tokens(&format!("{context}{c}"))?;
                // prefix_tokens adds BOS by hand when the context alone tokenizes to nothing
                if prefix.first() != joint.first() && prefix.len() == 1 {
                    joint.insert(0, prefix[0]);
                }
                Some(joint)
            })
            .collect::<Option<_>>()?;
        let keep = joints
            .iter()
            .map(|j| common_prefix(&prefix, j))
            .min()
            .unwrap_or(prefix.len())
            .max(1)
            .min(prefix.len());
        let base = prefix[..keep].to_vec();
        if joints
            .iter()
            .any(|j| j.len() < keep || j[..keep] != base[..])
        {
            return None;
        }
        self.sync_main(&base)?;
        let start = keep;
        let tails: Vec<Vec<LlamaToken>> = joints.iter().map(|j| j[keep..].to_vec()).collect();
        // Right edge: the last token counts every token that starts with its text.
        let sets: Vec<Vec<LlamaToken>> = tails
            .iter()
            .map(|t| t.last().map(|&l| self.last_set(l)).unwrap_or_default())
            .collect();
        let lse = log_sum_exp(&self.last_logits);
        let mut scores = Vec::with_capacity(tails.len());
        for (tail, set) in tails.iter().zip(&sets) {
            scores.push(match tail.first() {
                Some(_) if tail.len() == 1 => log_prob_set(&self.last_logits, lse, set)?,
                Some(&first) => log_prob_with(&self.last_logits, lse, first)?,
                None => 0.0,
            });
        }

        let pending: Vec<usize> = (0..tails.len()).filter(|&i| tails[i].len() > 1).collect();
        let budget = self.n_ctx.saturating_sub(start);
        let mut rest = pending.as_slice();
        let fitting = |rest: &[usize], limit: usize| {
            let mut used = 0;
            rest.iter()
                .take(MAX_BRANCHES)
                .take_while(|&&i| {
                    used += tails[i].len() - 1;
                    used <= limit
                })
                .count()
        };
        while !rest.is_empty() {
            let flat_take = if self.on_gpu {
                fitting(rest, budget.min(MAX_OUTPUTS))
            } else {
                0
            };
            let flat = flat_take > 0;
            let take = if flat {
                flat_take
            } else {
                fitting(rest, budget)
            };
            if take == 0 {
                return None;
            }
            let (group, tail_rest) = rest.split_at(take);
            rest = tail_rest;
            let ok = if flat {
                self.score_flat(start, group, &tails, &sets, &mut scores)
            } else {
                self.score_tree(start, group, &tails, &sets, &mut scores)
            };
            for b in 0..MAX_BRANCHES {
                self.clear_seq(SCRATCH + b as i32);
            }
            ok?;
        }
        Some(scores)
    }

    fn warm_up(&mut self) {
        if !self.on_gpu {
            let cands = ["你好".to_string(), "妳好".to_string()];
            self.score("今天", &cands);
            self.predict("今天天氣", 2, 0.0, &|| false);
            return;
        }
        let cands: Vec<String> = [
            "今天天氣很好",
            "今天天汽很好",
            "金天天氣很好",
            "今天天氣",
            "今天天氣恨好",
            "今天添氣很好",
            "今天天器很好",
        ]
        .map(String::from)
        .into();
        for n in [1, 4, 12] {
            let context = "我們明天下午要開會討論新產品的設計，".repeat(n);
            self.score(&context, &cands);
            self.predict(&format!("{context}{}", cands[0]), 8, 0.0, &|| false);
        }
        if let Some(tokens) = self.prefix_tokens(&cands.concat()) {
            for n in 1..=SMALL_BATCH.min(tokens.len()) {
                for all in [false, true] {
                    self.clear_seq(SCRATCH);
                    self.decode(SCRATCH, 0, &tokens[..n], |i| all || i + 1 == n);
                }
            }
        }
        self.reset();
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
        let mut best = if common > 0 && common == self.cached.len() && !self.last_logits.is_empty()
        {
            self.branch()?;
            match &tokens[common..] {
                [] => top(&self.last_logits),
                rest => {
                    let last = rest.len() - 1;
                    self.decode(SCRATCH, common, rest, |i| i == last)?;
                    top(self.ctx.get_logits_ith(i32::try_from(last).ok()?))
                }
            }
        } else {
            self.clear_seq(SCRATCH);
            let last = tokens.len() - 1;
            self.decode(SCRATCH, 0, &tokens, |i| i == last)?;
            top(self.ctx.get_logits_ith(i32::try_from(last).ok()?))
        };

        let floor = if min_prob > 0.0 {
            min_prob.min(1.0).ln()
        } else {
            f32::NEG_INFINITY
        };
        let mut confidence = 0.0f32;
        let mut bytes = Vec::new();
        let mut out = String::new();
        for pos in (tokens.len()..).take(max_chars * TOKENS_PER_CHAR) {
            if stop() {
                return None;
            }
            let Some((tok, lp)) = best else {
                break;
            };
            let vocab = self.model.vocab();
            if vocab.is_eog(tok) || vocab.is_control(tok) {
                break;
            }
            confidence += if lp.is_finite() {
                lp
            } else {
                f32::NEG_INFINITY
            };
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
                if trim_prediction(text, usize::MAX).as_deref() != Some(text) {
                    out = trimmed.unwrap_or_default();
                }
                break;
            }
            out = text.to_string();
            if self.decode(SCRATCH, pos, &[tok], |_| true).is_none() {
                break;
            }
            best = top(self.ctx.get_logits_ith(0));
        }
        self.clear_seq(SCRATCH);
        (!out.trim().is_empty()).then_some(out)
    }

    fn word_breaks(&mut self, text: &str) -> Vec<usize> {
        let vocab = self.model.vocab();
        let mut bytes = Vec::new();
        let mut breaks = Vec::new();
        for tok in vocab.tokenize(text.as_bytes(), false, false) {
            bytes.extend(vocab.token_to_piece(tok, false, None));
            if let Ok(done) = std::str::from_utf8(&bytes) {
                breaks.push(done.chars().count());
            }
        }
        let total = text.chars().count();
        breaks.retain(|&b| b > 0 && b < total);
        breaks.dedup();
        breaks
    }

    fn name(&self) -> &str {
        "llama.cpp"
    }

    fn accelerated(&self) -> bool {
        self.on_gpu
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

    fn log_prob(logits: &[f32], token: LlamaToken) -> Option<f32> {
        log_prob_with(logits, log_sum_exp(logits), token)
    }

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
    fn prefix_set_covers_longer_tokens() {
        let pieces: Vec<Vec<u8>> = ["並", "並不", "並且", "病", "，並且", ""]
            .iter()
            .map(|s| s.as_bytes().to_vec())
            .collect();
        let set = tokens_with_prefix(&pieces, "並".as_bytes());
        assert_eq!(set, vec![LlamaToken(0), LlamaToken(1), LlamaToken(2)]);
        assert!(tokens_with_prefix(&pieces, b"").is_empty());
        assert!(tokens_with_prefix(&pieces, &"並".as_bytes()[..2]).is_empty());
    }

    #[test]
    fn log_prob_set_sums_probabilities() {
        let logits = [0.0f32, 0.0, 0.0, 0.0];
        let lse = log_sum_exp(&logits);
        let lp = log_prob_set(&logits, lse, &[LlamaToken(0), LlamaToken(1)]).unwrap();
        assert!((lp - 0.5f32.ln()).abs() < 1e-5);
        assert_eq!(log_prob_set(&logits, lse, &[]), None);
    }

    #[test]
    fn top_skips_nan_logits() {
        let (tok, lp) = top(&[0.0, f32::NAN, 1.0]).unwrap();
        assert_eq!(tok, LlamaToken(2));
        assert!(lp < 0.0);
        assert_eq!(top(&[f32::NAN]), None);
        assert_eq!(top(&[]), None);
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
    fn predictions_after_a_diverging_prefix_match_fresh_ones() {
        let text = "昨天下了一整天的雨，今天天氣很好，我們一起去";
        let want = real_model().predict(text, 6, 0.0, &|| false);
        assert!(want.is_some());

        let mut m = real_model();
        m.score("昨天下了一整天的雨，今天天汽很差", &strings(&["a", "b"]))
            .unwrap();
        assert_eq!(m.predict(text, 6, 0.0, &|| false), want);
        assert_eq!(m.predict(text, 6, 0.0, &|| false), want);
    }

    #[test]
    #[ignore = "需要 IME_LLAMA_MODEL 指向 GGUF 模型檔"]
    fn shared_prefixes_score_like_separate_candidates() {
        let ctx = "我們晚上";
        let cands = strings(&[
            "你吃過犯了嗎",
            "你吃過飯了嗎",
            "你吃過飯了嘛",
            "妳吃過飯了嗎",
            "你吃過",
            "你吃過飯",
            "去",
        ]);
        let mut m = real_model();
        let together = m.score(ctx, &cands).unwrap();
        let alone: Vec<f32> = cands
            .iter()
            .map(|c| m.score(ctx, std::slice::from_ref(c)).unwrap()[0])
            .collect();
        let near = together
            .iter()
            .zip(&alone)
            .all(|(a, b)| (a - b).abs() < 0.25);
        assert!(near, "{together:?} vs {alone:?}");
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
    fn real_model_breaks_text_into_words() {
        let mut m = real_model();
        assert_eq!(m.word_breaks("我們明天去吃飯"), vec![2, 4, 5]);
        assert!(m.word_breaks("好").is_empty());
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
                completion: None,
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
