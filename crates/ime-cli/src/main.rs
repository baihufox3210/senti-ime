use std::borrow::Cow;
use std::error::Error;
use std::io::{self, BufRead, BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;

use ime_core::decoder::{Decoder, SegKind, Segment};
use ime_core::keymap::{Keymap, ZhuyinKey};
use ime_core::llm::CompletionHint;
use ime_core::segment::{Span, segment};
use ime_core::syllable::{Syllable, Tone};
use ime_core::{
    Dachen, Effect, Engine, EngineConfig, EnglishLexicon, MemLexicon, english, raw_from_str,
};
use ime_history::{FileStore, HistoryEvent, HistoryStore};
use ime_platform::{FileKeyStore, paths};
use ime_protocol::{CtxId, KeyEvent, ShellMsg};
use std::collections::HashMap;
use std::sync::Arc;

#[cfg_attr(not(feature = "llama"), allow(dead_code))]
mod bench;
mod ghost;
mod ngram;
mod replay;

use ghost::*;
use replay::*;

const SAMPLE_LEX: &str = include_str!("../../../data/zh/lexicon.sample.tsv");
const SAMPLE_EN: &str = include_str!("../../../data/en/words.sample.txt");

const USAGE: &str = "\
用法：
  ime-cli decode [按鍵...]       顯示分段與轉換結果；沒有按鍵參數時從 stdin 逐行讀取
  ime-cli nbest <k> [按鍵...]    列出前 k 名整句候選；沒有按鍵參數時從 stdin 逐行讀取
  ime-cli eval [--llm] <cases.tsv>
                                 跑評估集（按鍵<TAB>期望文字[<TAB>前文]），有失敗案例時結束碼為 1；
                                 --llm 透過完整輸入引擎與語言模型轉換（需 llama 功能）
  ime-cli replay [--llm] [--show]
                                 用自己的輸入紀錄評估：把送出過的句子依詞庫讀音轉回大千按鍵重打，
                                 只印統計數字；--show 另外列出轉錯的句子（只輸出到終端機）；
                                 --first N 只用最早的 N 句（固定範圍才能公平比較模型）；
                                 --out 檔案 逐句寫入 1／0（不含內容），供 eval/bench/compare.py 做配對檢定
  ime-cli ghost-replay [--no-phrases] [--no-model] [--complete 信心門檻 [--complete-first]] [--first N] [--out 檔案]
                                 用自己的輸入紀錄評估幽靈文字：逐字以正確的前文與已打部分詢問，
                                 先查常用片語（只用該句之前的紀錄建立）再問語言模型；提示完全吻合就按右鍵，
                                 只有前幾個詞吻合就按 Shift+右鍵逐詞接受，只印統計；
                                 --no-phrases／--no-model 只評估其中一種（評估模型需 llama 功能）；
                                 --out 逐句寫入「淨省鍵數<TAB>鍵數」（不含內容）
  ime-cli ngram --out 目錄 [--min-count N] [--weight W] [--unigram-weight U] [--unigram-cap C] [--min-bonus B]
                                 從 stdin 讀語料（一行一段文字），用 IME_LEXICON 的詞分詞後統計，
                                 寫出 unigram.tsv（語料與詞庫頻率的落差）與 bigram.tsv（搭配強度，
                                 。代表句首／句尾）；預設 min-count 5、weight 0.8、unigram-weight 0.8、
                                 unigram-cap 4、min-bonus 0.5
  ime-cli bench-lm (--corpus 檔案 | --history) [--limit N] [--out 檔案]
                                 語言模型基準：每字位元數（跨詞表可比）與同音詞判別力（需 llama 功能）；
                                 --corpus 一行一段文字；--history 用自己的輸入紀錄，只印統計

環境變數：
  IME_LEXICON      中文詞庫路徑，未設定時使用內建範例
  IME_ENGLISH      英文字表路徑，未設定時使用內建範例
  IME_BIGRAM       語料詞 bigram 加分檔（前詞<TAB>後詞<TAB>加分），未設定時不使用
  IME_UNIGRAM      語料詞頻修正檔（詞<TAB>加分），未設定時不使用
  IME_LLAMA_MODEL  --llm 使用的 GGUF 模型
  IME_LLAMA_LOG    設定後顯示 llama.cpp 的日誌（預設靜音）
  IME_SWITCH_MARGIN   覆寫語言模型切換門檻
  IME_COST_WEIGHT     覆寫切換門檻中解碼成本差的權重
  IME_TIE_MARGIN      覆寫解碼成本幾乎相同時的切換門檻
  IME_GHOST_MIN_PROB  覆寫幽靈文字的機率門檻";

const GHOST_USAGE: &str = "用法：ime-cli ghost-replay [--no-phrases] [--no-model] [--complete 信心門檻 [--complete-first]] [--first N] [--out 檔案]";

type CliResult<T> = Result<T, Box<dyn Error>>;

fn load(var: &str, fallback: &'static str) -> CliResult<Cow<'static, str>> {
    let Some(path) = std::env::var_os(var) else {
        return Ok(Cow::Borrowed(fallback));
    };
    let path = Path::new(&path);
    std::fs::read_to_string(path)
        .map(Cow::Owned)
        .map_err(|e| format!("讀取 {var}={} 失敗：{e}", path.display()).into())
}

struct Ime {
    lex: Arc<MemLexicon>,
    en: Arc<EnglishLexicon>,
    cfg: EngineConfig,
}

impl Ime {
    fn load() -> CliResult<Self> {
        let mut lex = MemLexicon::from_tsv(&load("IME_LEXICON", SAMPLE_LEX)?)
            .map_err(|e| format!("中文詞庫格式錯誤：{e}"))?;
        if let Some(path) = std::env::var_os("IME_UNIGRAM") {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("讀取 {} 失敗：{e}", path.to_string_lossy()))?;
            lex = lex
                .with_corpus_unigrams_tsv(&text)
                .map_err(|e| format!("語料詞頻修正格式錯誤：{e}"))?;
        }
        if let Some(path) = std::env::var_os("IME_BIGRAM") {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("讀取 {} 失敗：{e}", path.to_string_lossy()))?;
            lex = lex
                .with_corpus_bigrams_tsv(&text)
                .map_err(|e| format!("語料 bigram 格式錯誤：{e}"))?;
        }
        let en = EnglishLexicon::from_list(&load("IME_ENGLISH", SAMPLE_EN)?)
            .map_err(|e| format!("英文字表格式錯誤：{e}"))?;
        Ok(Ime {
            lex: Arc::new(lex),
            en: Arc::new(en),
            cfg: EngineConfig::default(),
        })
    }

    fn spans(&self, keys: &str) -> Vec<Span> {
        segment(
            &raw_from_str(keys),
            &Dachen,
            &*self.lex,
            &self.en,
            &self.cfg.costs,
        )
    }

    fn decoder(&self) -> Decoder {
        Decoder::new(self.cfg.decode.clone())
    }

    fn convert(&self, keys: &str) -> Vec<Segment> {
        self.decoder().decode(&self.spans(keys), &*self.lex, &[])
    }

    fn nbest(&self, keys: &str, k: usize) -> Vec<(f32, Vec<Segment>)> {
        self.decoder()
            .nbest_scored(&self.spans(keys), &*self.lex, &[], k)
    }
}

struct Typist {
    engine: Engine,
    #[cfg(feature = "llama")]
    predictor: Option<ime_predictor::Predictor>,
    ctx: CtxId,
}

impl Typist {
    fn new(ime: &Ime, llm: bool) -> CliResult<Self> {
        let cfg = EngineConfig {
            enable_llm: llm,
            ..ime.cfg.clone()
        };
        let engine = Engine::new(
            Box::new(Dachen),
            Arc::clone(&ime.lex) as _,
            Arc::clone(&ime.en),
            cfg,
        );
        Ok(Typist {
            engine,
            #[cfg(feature = "llama")]
            predictor: if llm { Some(load_predictor()?) } else { None },
            ctx: 0,
        })
    }

    fn job(&mut self, keys: &str, context: &str) -> (String, Option<ime_core::llm::LlmJob>) {
        self.ctx += 1;
        let ctx = self.ctx;
        self.engine.handle(ShellMsg::FocusIn {
            ctx,
            program: "ime-cli".into(),
            caps: 0,
        });
        if !context.is_empty() {
            self.engine.handle(ShellMsg::Surrounding {
                ctx,
                text: context.into(),
                cursor: u32::try_from(context.len()).unwrap_or(u32::MAX),
            });
        }
        for c in keys.chars() {
            self.engine.handle(ShellMsg::Key {
                ctx,
                key: KeyEvent::char(c),
            });
        }
        let job = self
            .engine
            .take_effects()
            .into_iter()
            .rev()
            .find_map(|f| match f {
                Effect::Llm(job) if job.ctx == ctx => Some(job),
                _ => None,
            });
        let out = self.engine.composition(ctx);
        self.engine.handle(ShellMsg::Destroy { ctx });
        (out, job)
    }

    #[cfg(feature = "llama")]
    fn type_steps(
        &mut self,
        keys: &str,
        context: &str,
    ) -> Vec<(char, String, Vec<String>, Option<usize>, Option<String>)> {
        self.ctx += 1;
        let ctx = self.ctx;
        self.engine.handle(ShellMsg::FocusIn {
            ctx,
            program: "ime-cli".into(),
            caps: 0,
        });
        if !context.is_empty() {
            self.engine.handle(ShellMsg::Surrounding {
                ctx,
                text: context.into(),
                cursor: u32::try_from(context.len()).unwrap_or(u32::MAX),
            });
        }
        let mut steps = Vec::new();
        for c in keys.chars() {
            self.engine.handle(ShellMsg::Key {
                ctx,
                key: KeyEvent::char(c),
            });
            let job = self
                .engine
                .take_effects()
                .into_iter()
                .rev()
                .find_map(|f| match f {
                    Effect::Llm(job) if job.ctx == ctx => Some(job),
                    _ => None,
                });
            let (cands, best) = match (job, self.predictor.as_mut()) {
                (Some(job), Some(p)) => {
                    let res = p.run(&job);
                    let best = res.best;
                    self.engine.apply_llm(res);
                    (job.candidates.clone(), best)
                }
                _ => (Vec::new(), None),
            };
            steps.push((
                c,
                self.engine.composition(ctx),
                cands,
                best,
                self.engine.ghost(ctx),
            ));
        }
        self.engine.handle(ShellMsg::Destroy { ctx });
        steps
    }

    fn convert(&mut self, keys: &str, context: &str) -> String {
        self.ctx += 1;
        let ctx = self.ctx;
        self.engine.handle(ShellMsg::FocusIn {
            ctx,
            program: "ime-cli".into(),
            caps: 0,
        });
        if !context.is_empty() {
            self.engine.handle(ShellMsg::Surrounding {
                ctx,
                text: context.into(),
                cursor: u32::try_from(context.len()).unwrap_or(u32::MAX),
            });
        }
        for c in keys.chars() {
            self.engine.handle(ShellMsg::Key {
                ctx,
                key: KeyEvent::char(c),
            });
        }
        let job = self
            .engine
            .take_effects()
            .into_iter()
            .rev()
            .find_map(|f| match f {
                Effect::Llm(job) if job.ctx == ctx => Some(job),
                _ => None,
            });
        #[cfg(feature = "llama")]
        if let (Some(mut job), Some(p)) = (job, self.predictor.as_mut()) {
            loop {
                self.engine.apply_llm(p.run(&job));
                let next = self
                    .engine
                    .take_effects()
                    .into_iter()
                    .rev()
                    .find_map(|f| match f {
                        Effect::Llm(j) if j.ctx == ctx => Some(j),
                        _ => None,
                    });
                match next {
                    Some(j) => job = j,
                    None => break,
                }
            }
        }
        #[cfg(not(feature = "llama"))]
        drop(job);
        let out = self.engine.composition(ctx);
        self.engine.handle(ShellMsg::Destroy { ctx });
        out
    }
}

#[cfg(feature = "llama")]
fn load_model() -> CliResult<ime_predictor::llama::LlamaModel> {
    use ime_predictor::LanguageModel;
    use ime_predictor::llama::{LlamaConfig, LlamaModel};
    let path = std::env::var_os("IME_LLAMA_MODEL").ok_or("--llm 需要設定 IME_LLAMA_MODEL")?;
    let mut model =
        LlamaModel::load(&LlamaConfig::new(path)).map_err(|e| format!("載入語言模型失敗：{e}"))?;
    eprintln!("語言模型裝置：{}", model.device());
    model.warm_up();
    Ok(model)
}

#[cfg(feature = "llama")]
fn load_predictor() -> CliResult<ime_predictor::Predictor> {
    use ime_predictor::{Predictor, PredictorConfig};
    let mut cfg = PredictorConfig::default();
    if let Some(m) = std::env::var("IME_SWITCH_MARGIN")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
    {
        cfg.switch_margin = m;
        cfg.min_switch_margin = m;
        cfg.tie_margin = cfg.tie_margin.min(m);
    }
    if let Some(m) = std::env::var("IME_TIE_MARGIN")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
    {
        cfg.tie_margin = m;
    }
    if let Some(w) = std::env::var("IME_COST_WEIGHT")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
    {
        cfg.cost_weight = w;
    }
    if let Some(p) = std::env::var("IME_GHOST_MIN_PROB")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
    {
        cfg.ghost_min_prob = p;
    }
    Ok(Predictor::new(Box::new(load_model()?), cfg))
}

fn text(segs: &[Segment]) -> String {
    segs.iter().map(|s| s.text.as_str()).collect()
}

fn inputs(args: &[String]) -> Box<dyn Iterator<Item = io::Result<String>> + '_> {
    if args.is_empty() {
        Box::new(io::stdin().lock().lines())
    } else {
        Box::new(args.iter().cloned().map(Ok))
    }
}

fn decode(ime: &Ime, args: &[String]) -> CliResult<ExitCode> {
    let mut out = BufWriter::new(io::stdout().lock());
    for keys in inputs(args) {
        let keys = keys?;
        let segs = ime.convert(&keys);
        writeln!(out, "{keys:?} → {}", text(&segs))?;
        for s in &segs {
            let kind = match s.kind {
                SegKind::Zh => "中",
                SegKind::En => "英",
            };
            let zhuyin: Vec<String> = s.syllables.iter().map(ToString::to_string).collect();
            let pending = if s.pending { " 未完成" } else { "" };
            let alts = match s.kind {
                SegKind::Zh => s.alternatives.clone(),
                SegKind::En if s.text.trim().is_empty() => Vec::new(),
                SegKind::En => english::alternatives(&s.text, &ime.en, 5),
            };
            writeln!(
                out,
                "  [{kind}{pending}] {:?} raw={:?} {} 候選={:?}",
                s.text,
                s.raw,
                zhuyin.join(" "),
                &alts[..alts.len().min(5)],
            )?;
        }
    }
    out.flush()?;
    Ok(ExitCode::SUCCESS)
}

fn nbest(ime: &Ime, k: usize, args: &[String]) -> CliResult<ExitCode> {
    let mut out = BufWriter::new(io::stdout().lock());
    for keys in inputs(args) {
        let keys = keys?;
        writeln!(out, "{keys:?}")?;
        for (i, (cost, sent)) in ime.nbest(&keys, k).iter().enumerate() {
            let words: Vec<&str> = sent.iter().map(|s| s.text.as_str()).collect();
            writeln!(
                out,
                "  {}. {}  [{}]  {cost:.2}",
                i + 1,
                text(sent),
                words.join(" | ")
            )?;
        }
    }
    out.flush()?;
    Ok(ExitCode::SUCCESS)
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// stdin: keys<TAB>context ; stdout: one JSON per line with the LLM job candidates and costs
/// (candidates[0] is the engine default). Used to build senti-ime v3 training/eval data.
fn jobs(ime: &Ime) -> CliResult<ExitCode> {
    // enable_llm = true so the engine emits LLM jobs; built without the llama feature, no model is loaded.
    let mut typist = Typist::new(ime, true)?;
    let mut out = BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let line = line?;
        let mut f = line.split('\t');
        let keys = f.next().unwrap_or("");
        let context = f.next().unwrap_or("");
        let (default, job) = typist.job(keys, context);
        let (cands, costs) = match job {
            Some(j) => (j.candidates.clone(), j.costs.clone()),
            None => (vec![default.clone()], vec![None]),
        };
        let cands: Vec<String> = cands.iter().map(|c| json_str(c)).collect();
        let costs: Vec<String> = costs
            .iter()
            .map(|c| c.map_or("null".to_string(), |v| format!("{v:.4}")))
            .collect();
        writeln!(
            out,
            "{{\"default\":{},\"candidates\":[{}],\"costs\":[{}]}}",
            json_str(&default),
            cands.join(","),
            costs.join(",")
        )?;
    }
    out.flush()?;
    Ok(ExitCode::SUCCESS)
}

/// stdin: keys<TAB>context. Types key by key; after every key the pending LLM job (if any) is run
/// with the model and applied, as the daemon does. Prints the composition after each key.
#[cfg(feature = "llama")]
fn type_sim(ime: &Ime) -> CliResult<ExitCode> {
    let mut typist = Typist::new(ime, true)?;
    let mut out = BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let line = line?;
        let mut f = line.split('\t');
        let keys = f.next().unwrap_or("");
        let context = f.next().unwrap_or("");
        let steps = typist.type_steps(keys, context);
        writeln!(out, "{keys:?} 前文={context:?}")?;
        for (k, comp, cands, best, ghost) in steps {
            let ghost = ghost.map_or(String::new(), |g| format!("   幽靈={g:?}"));
            writeln!(
                out,
                "  +{k:?} → {comp}   LLM候選={cands:?} 選={best:?}{ghost}"
            )?;
        }
    }
    out.flush()?;
    Ok(ExitCode::SUCCESS)
}

fn eval(ime: &Ime, path: &str, llm: bool) -> CliResult<ExitCode> {
    if llm && !cfg!(feature = "llama") {
        return Err("--llm 需要以 llama 功能編譯：cargo run -p ime-cli --features llama".into());
    }
    let mut typist = Typist::new(ime, llm)?;
    let src = std::fs::read_to_string(path).map_err(|e| format!("讀取評估集 {path} 失敗：{e}"))?;
    let mut out = BufWriter::new(io::stdout().lock());
    let (mut total, mut ok) = (0usize, 0usize);

    for (i, line) in src.lines().enumerate() {
        let line_no = i + 1;
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let (Some(keys), Some(want)) = (fields.next(), fields.next()) else {
            return Err(format!("{path}:{line_no}：缺少 <TAB> 分隔的期望文字").into());
        };
        let context = fields.next().unwrap_or("");
        total += 1;
        let got = typist.convert(keys, context);
        if got == want {
            ok += 1;
        } else {
            writeln!(
                out,
                "✗ {path}:{line_no} {keys:?}\n    期望 {context}[{want}]\n    得到 {context}[{got}]"
            )?;
        }
    }

    if total == 0 {
        return Err(format!("{path} 沒有任何評估案例").into());
    }
    let rate = ok as f64 * 100.0 / total as f64;
    writeln!(out, "整句正確 {ok}/{total}（{rate:.1}%）")?;
    out.flush()?;
    Ok(if ok == total {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(not(feature = "llama"))]
fn bench_lm(_: &Ime, _: &[String]) -> CliResult<ExitCode> {
    Err("bench-lm 需要以 llama 功能編譯：cargo run -p ime-cli --features llama".into())
}

#[cfg(feature = "llama")]
fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        for piece in line.split_inclusive(['。', '！', '？', '；', '!', '?', ';']) {
            let piece = piece.trim();
            if piece.chars().count() >= 4 {
                out.push(piece.to_string());
            }
        }
    }
    out
}

#[cfg(feature = "llama")]
fn bench_lm(ime: &Ime, args: &[String]) -> CliResult<ExitCode> {
    use ime_predictor::LanguageModel;
    const BPC_CHARS: usize = 100;
    let history = args.iter().any(|a| a == "--history");
    let corpus = flag_value(args, "--corpus")?;
    let mut sentences = match (history, corpus) {
        (true, None) => open_history()?
            .events()?
            .into_iter()
            .filter_map(|(_, ev)| match ev {
                HistoryEvent::Committed { words, .. } => Some(words.concat()),
                _ => None,
            })
            .filter(|s| s.chars().count() >= 4)
            .collect(),
        (false, Some(path)) => split_sentences(&std::fs::read_to_string(path)?),
        _ => return Err("bench-lm 需要 --corpus 檔案 或 --history 其中一個".into()),
    };
    if let Some(n) = count_flag(args, "--limit")? {
        sentences.truncate(n);
    }
    if sentences.is_empty() {
        return Err("沒有可用的句子".into());
    }
    let exact = ime.lex.with_exact_tones(true);
    let readings = exact.word_readings();
    let mut model = load_model()?;

    let mut nats = 0.0f64;
    let mut chars = 0usize;
    let mut rows = String::new();
    let mut unscored = 0usize;
    for (i, s) in sentences.iter().enumerate() {
        let s: String = s.chars().take(BPC_CHARS).collect();
        let Some(lp) = model
            .score("", std::slice::from_ref(&s))
            .and_then(|v| v.first().copied())
        else {
            unscored += 1;
            continue;
        };
        nats += f64::from(-lp);
        chars += s.chars().count();
        rows.push_str(&format!("b\t{i}\t{:.4}\n", -lp));
    }

    let (mut n, mut top1, mut recip, mut margin) = (0usize, 0usize, 0.0f64, 0.0f64);
    let mut by_len = [(0usize, 0usize); 2];
    let mut candidates = 0usize;
    for (i, s) in sentences.iter().enumerate() {
        for (k, case) in bench::homophone_cases(s, &exact, &readings)
            .into_iter()
            .enumerate()
        {
            let Some(scores) = model.score(&case.prefix, &case.cands) else {
                continue;
            };
            let Some(o) = bench::judge(&scores) else {
                continue;
            };
            n += 1;
            candidates += case.cands.len();
            top1 += usize::from(o.rank == 0);
            recip += 1.0 / (o.rank + 1) as f64;
            margin += f64::from(o.margin.clamp(-20.0, 20.0));
            let slot = &mut by_len[usize::from(case.word_chars > 1)];
            slot.0 += 1;
            slot.1 += usize::from(o.rank == 0);
            rows.push_str(&format!("h\t{i}.{k}\t{}\n", u8::from(o.rank == 0)));
        }
    }
    if n == 0 {
        return Err("沒有產生任何同音詞題目".into());
    }
    let pct = |a: usize, b: usize| a as f64 * 100.0 / b.max(1) as f64;
    let (lo, hi) = bench::wilson(top1, n);
    println!(
        "句子 {}（無法評分 {unscored}），評分字數 {chars}",
        sentences.len()
    );
    println!(
        "每字位元數 {:.4} bits/char（每字困惑度 {:.2}）",
        nats / std::f64::consts::LN_2 / chars as f64,
        (nats / chars as f64).exp()
    );
    println!(
        "同音詞判別 {n} 題（平均 {:.1} 個候選）：首選正確 {:.1}%（95% 信賴區間 {lo:.1}–{hi:.1}），MRR {:.3}，平均分差 {:.2} nats",
        candidates as f64 / n as f64,
        pct(top1, n),
        recip / n as f64,
        margin / n as f64
    );
    for (label, (t, ok)) in ["單字詞", "多字詞"].iter().zip(by_len) {
        println!("  {label} {t} 題：{:.1}%", pct(ok, t));
    }
    if let Some(path) = flag_value(args, "--out")? {
        std::fs::write(path, rows)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn run() -> CliResult<ExitCode> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((cmd, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return Ok(ExitCode::from(2));
    };
    match cmd.as_str() {
        "decode" => decode(&Ime::load()?, rest),
        "nbest" => {
            let k = rest
                .first()
                .and_then(|k| k.parse::<usize>().ok())
                .filter(|&k| k > 0)
                .ok_or("nbest 需要正整數 k，例如：ime-cli nbest 5 su3cl3")?;
            nbest(&Ime::load()?, k, &rest[1..])
        }
        "jobs" => jobs(&Ime::load()?),
        #[cfg(feature = "llama")]
        "type" => type_sim(&Ime::load()?),
        "eval" => match rest {
            [path] => eval(&Ime::load()?, path, false),
            [flag, path] if flag == "--llm" => eval(&Ime::load()?, path, true),
            _ => Err("用法：ime-cli eval [--llm] <cases.tsv>".into()),
        },
        "replay" => {
            let known = ["--llm", "--show", "--first", "--out"];
            let mut skip = false;
            for a in rest {
                if std::mem::take(&mut skip) {
                    continue;
                }
                skip = a == "--first" || a == "--out";
                if !known.contains(&a.as_str()) {
                    return Err(
                        "用法：ime-cli replay [--llm] [--show] [--first N] [--out 檔案]".into(),
                    );
                }
            }
            replay(
                &Ime::load()?,
                ReplayOpts {
                    llm: rest.iter().any(|a| a == "--llm"),
                    show: rest.iter().any(|a| a == "--show"),
                    first: count_flag(rest, "--first")?,
                    out: flag_value(rest, "--out")?.map(str::to_string),
                },
            )
        }
        "ghost-replay" => {
            let known = [
                "--no-phrases",
                "--no-model",
                "--complete",
                "--complete-first",
                "--first",
                "--out",
            ];
            let mut skip = false;
            for a in rest {
                if std::mem::take(&mut skip) {
                    continue;
                }
                skip = a == "--first" || a == "--out" || a == "--complete";
                if !known.contains(&a.as_str()) {
                    return Err(GHOST_USAGE.into());
                }
            }
            ghost_replay(
                &Ime::load()?,
                GhostOpts {
                    phrases: !rest.iter().any(|a| a == "--no-phrases"),
                    model: !rest.iter().any(|a| a == "--no-model"),
                    complete: flag_value(rest, "--complete")?
                        .map(|v| v.parse::<f32>().map_err(|_| GHOST_USAGE))
                        .transpose()?,
                    complete_first: rest.iter().any(|a| a == "--complete-first"),
                    first: count_flag(rest, "--first")?,
                    out: flag_value(rest, "--out")?.map(str::to_string),
                },
            )
        }
        "bench-lm" => bench_lm(&Ime::load()?, rest),
        "ngram" => {
            let known = [
                "--out",
                "--min-count",
                "--weight",
                "--unigram-weight",
                "--unigram-cap",
                "--min-bonus",
            ];
            if rest.len() % 2 != 0 || rest.iter().step_by(2).any(|a| !known.contains(&a.as_str())) {
                return Err(ngram::NGRAM_USAGE.into());
            }
            let num = |flag: &str, default: f64| -> CliResult<f64> {
                flag_value(rest, flag)?.map_or(Ok(default), |v| {
                    v.parse::<f64>().map_err(|_| ngram::NGRAM_USAGE.into())
                })
            };
            ngram::ngram(
                &load("IME_LEXICON", SAMPLE_LEX)?,
                ngram::NgramOpts {
                    out: flag_value(rest, "--out")?
                        .ok_or(ngram::NGRAM_USAGE)?
                        .to_string(),
                    min_count: num("--min-count", 5.0)? as u32,
                    weight: num("--weight", 0.8)?,
                    unigram_weight: num("--unigram-weight", 0.8)?,
                    unigram_cap: num("--unigram-cap", 4.0)?,
                    min_bonus: num("--min-bonus", 0.5)?,
                },
            )?;
            Ok(ExitCode::SUCCESS)
        }
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        other => {
            eprintln!("未知的指令：{other}\n\n{USAGE}");
            Ok(ExitCode::from(2))
        }
    }
}

fn main() -> ExitCode {
    run().unwrap_or_else(|e| {
        if e.downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
        {
            return ExitCode::SUCCESS;
        }
        eprintln!("錯誤：{e}");
        ExitCode::from(2)
    })
}

#[cfg(test)]
mod tests;
