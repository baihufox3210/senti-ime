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
  ime-cli bench-lm (--corpus 檔案 | --history) [--limit N] [--out 檔案]
                                 語言模型基準：每字位元數（跨詞表可比）與同音詞判別力（需 llama 功能）；
                                 --corpus 一行一段文字；--history 用自己的輸入紀錄，只印統計

環境變數：
  IME_LEXICON      中文詞庫路徑，未設定時使用內建範例
  IME_ENGLISH      英文字表路徑，未設定時使用內建範例
  IME_BIGRAM       語料詞 bigram 加分檔（前詞<TAB>後詞<TAB>加分），未設定時不使用
  IME_LLAMA_MODEL  --llm 使用的 GGUF 模型
  IME_LLAMA_LOG    設定後顯示 llama.cpp 的日誌（預設靜音）
  IME_SWITCH_MARGIN   覆寫語言模型切換門檻
  IME_COST_WEIGHT     覆寫切換門檻中解碼成本差的權重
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

const REPLAY_CONTEXT_SECS: u64 = 600;

fn dachen_keys(syl: &Syllable) -> Option<String> {
    let km = Dachen;
    let find = |want: ZhuyinKey| km.keys().into_iter().find(|&k| km.map(k) == Some(want));
    let mut out = String::new();
    for part in [
        syl.initial.map(ZhuyinKey::Initial),
        syl.medial.map(ZhuyinKey::Medial),
        syl.rime.map(ZhuyinKey::Rime),
    ]
    .into_iter()
    .flatten()
    {
        out.push(find(part)?);
    }
    out.push(find(ZhuyinKey::Tone(syl.tone.unwrap_or(Tone::T1)))?);
    Some(out)
}

fn syllable_keys(
    words: &[String],
    readings: &HashMap<String, Vec<Syllable>>,
) -> Option<Vec<String>> {
    let mut keys = Vec::new();
    for w in words {
        let syls: Vec<&Syllable> = match readings.get(w) {
            Some(s) => s.iter().collect(),
            None => w
                .chars()
                .map(|c| readings.get(c.encode_utf8(&mut [0; 4]) as &str)?.first())
                .collect::<Option<_>>()?,
        };
        for syl in syls {
            keys.push(dachen_keys(syl)?);
        }
    }
    Some(keys)
}

fn sentence_keys(words: &[String], readings: &HashMap<String, Vec<Syllable>>) -> Option<String> {
    syllable_keys(words, readings).map(|k| k.concat())
}

fn char_keys(words: &[String], readings: &HashMap<String, Vec<Syllable>>) -> Option<Vec<usize>> {
    let keys = syllable_keys(words, readings)?;
    (keys.len() == words.iter().map(|w| w.chars().count()).sum::<usize>())
        .then(|| keys.iter().map(String::len).collect())
}

fn open_history() -> CliResult<FileStore> {
    let keys = FileKeyStore::new(paths::config_dir().join("keys"));
    let path = paths::data_dir().join(ime_history::FILE_NAME);
    if !keys.has(ime_history::KEY_NAME) || !path.is_file() {
        return Err(format!("找不到輸入紀錄：{}", path.display()).into());
    }
    let key = keys.get_or_create(ime_history::KEY_NAME)?;
    Ok(FileStore::open(path, &key)?)
}

struct ReplayOpts {
    llm: bool,
    show: bool,
    first: Option<usize>,
    out: Option<String>,
}

fn flag_value<'a>(args: &'a [String], name: &str) -> CliResult<Option<&'a str>> {
    match args.iter().position(|a| a == name) {
        None => Ok(None),
        Some(i) => args
            .get(i + 1)
            .map(|v| Some(v.as_str()))
            .ok_or_else(|| format!("{name} 需要一個值").into()),
    }
}

fn count_flag(args: &[String], name: &str) -> CliResult<Option<usize>> {
    flag_value(args, name)?
        .map(|v| {
            v.parse::<usize>()
                .ok()
                .filter(|&n| n > 0)
                .ok_or_else(|| format!("{name} 需要正整數").into())
        })
        .transpose()
}

fn replay(ime: &Ime, opts: ReplayOpts) -> CliResult<ExitCode> {
    let ReplayOpts {
        llm,
        show,
        first,
        out: out_path,
    } = opts;
    let mut outcomes = String::new();
    if llm && !cfg!(feature = "llama") {
        return Err("--llm 需要以 llama 功能編譯：cargo run -p ime-cli --features llama".into());
    }
    let events = open_history()?.events()?;
    let readings = ime.lex.word_readings();
    let mut typist = Typist::new(ime, llm)?;
    let mut plain = Typist::new(ime, false)?;
    let mut out = BufWriter::new(io::stdout().lock());
    let (mut total, mut ok, mut skipped) = (0usize, 0usize, 0usize);
    let (mut fixed, mut broken) = (0usize, 0usize);
    let (mut chars, mut right) = (0usize, 0usize);
    let mut last: HashMap<String, (u64, String)> = HashMap::new();

    for (ts, ev) in events {
        let HistoryEvent::Committed { program, words } = ev else {
            continue;
        };
        let want = words.concat();
        if want.is_empty() {
            continue;
        }
        let Some(keys) = sentence_keys(&words, &readings) else {
            skipped += 1;
            continue;
        };
        let context = last
            .get(&program)
            .filter(|(at, _)| ts.saturating_sub(*at) <= REPLAY_CONTEXT_SECS)
            .map(|(_, t)| t.clone())
            .unwrap_or_default();
        let got = typist.convert(&keys, &context);
        if llm {
            let base = plain.convert(&keys, &context);
            fixed += usize::from(base != want && got == want);
            broken += usize::from(base == want && got != want);
        }
        total += 1;
        outcomes.push_str(if got == want { "1\n" } else { "0\n" });
        chars += want.chars().count();
        right += want
            .chars()
            .zip(got.chars())
            .filter(|(a, b)| a == b)
            .count();
        if got == want {
            ok += 1;
        } else if show {
            writeln!(out, "✗ 期望 {want}\n  得到 {got}")?;
        }
        last.insert(program, (ts, want));
        if first.is_some_and(|n| total >= n) {
            break;
        }
    }

    if total == 0 {
        return Err("輸入紀錄裡沒有可重打的句子".into());
    }
    let pct = |a: usize, b: usize| a as f64 * 100.0 / b.max(1) as f64;
    writeln!(
        out,
        "整句正確 {ok}/{total}（{:.1}%），逐字正確 {right}/{chars}（{:.1}%），找不到讀音而略過 {skipped} 句",
        pct(ok, total),
        pct(right, chars)
    )?;
    if llm {
        writeln!(out, "語言模型改對 {fixed} 句、改錯 {broken} 句")?;
    }
    out.flush()?;
    if let Some(path) = out_path {
        std::fs::write(path, outcomes)?;
    }
    Ok(ExitCode::SUCCESS)
}

struct Ghost {
    text: String,
    breaks: Vec<usize>,
    kind: GhostKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum GhostKind {
    Phrase,
    Word,
    #[cfg_attr(not(feature = "llama"), allow(dead_code))]
    Model,
}

#[derive(Default, Debug, PartialEq)]
struct GhostSource {
    shown: usize,
    exact: usize,
    partial: usize,
    first: usize,
    saved_chars: usize,
    saved_keys: usize,
}

#[derive(Default, Debug, PartialEq)]
struct GhostTally {
    sentences: usize,
    chars: usize,
    keys: usize,
    asked: usize,
    presses: usize,
    phrase: GhostSource,
    word: GhostSource,
    model: GhostSource,
}

impl GhostTally {
    fn sentence(
        &mut self,
        want: &[(char, usize)],
        mut ghost_at: impl FnMut(&str) -> Option<Ghost>,
    ) -> usize {
        let mut saved = 0;
        self.sentences += 1;
        self.chars += want.len();
        self.keys += want.iter().map(|&(_, k)| k).sum::<usize>();
        let mut i = 1;
        while i < want.len() {
            self.asked += 1;
            let typed: String = want[..i].iter().map(|&(c, _)| c).collect();
            let Some(ghost) = ghost_at(&typed) else {
                i += 1;
                continue;
            };
            let text: Vec<char> = ghost.text.chars().collect();
            let m = text
                .iter()
                .zip(&want[i..])
                .take_while(|(a, (b, _))| *a == b)
                .count();
            let src = match ghost.kind {
                GhostKind::Phrase => &mut self.phrase,
                GhostKind::Word => &mut self.word,
                GhostKind::Model => &mut self.model,
            };
            src.shown += 1;
            src.first += usize::from(m > 0);
            let (take, presses) = if m == text.len() {
                src.exact += 1;
                (m, 1)
            } else {
                let words = ghost.breaks.iter().take_while(|&&b| b <= m).count();
                let take = ghost.breaks[..words].last().copied().unwrap_or(0);
                src.partial += usize::from(take > 0);
                (take, words)
            };
            if take == 0 {
                i += 1;
                continue;
            }
            let keys: usize = want[i..i + take].iter().map(|&(_, k)| k).sum();
            let net = keys.saturating_sub(presses);
            src.saved_chars += take;
            src.saved_keys += net;
            self.presses += presses;
            saved += net;
            i += take;
        }
        saved
    }
}

struct GhostOpts {
    phrases: bool,
    model: bool,
    complete: Option<f32>,
    complete_first: bool,
    first: Option<usize>,
    out: Option<String>,
}

#[cfg(feature = "llama")]
type ModelGhost = ime_predictor::Predictor;
#[cfg(not(feature = "llama"))]
type ModelGhost = std::convert::Infallible;

#[cfg(feature = "llama")]
fn model_ghost(predictor: &mut ModelGhost, context: &str, typed: &str) -> Option<Ghost> {
    let res = predictor.run(&ime_core::llm::LlmJob {
        ctx: 0,
        generation: 0,
        context: context.to_string(),
        candidates: vec![typed.to_string()],
        costs: vec![None],
        want_prediction: true,
        completion: None,
    });
    res.ghost.map(|text| Ghost {
        text,
        breaks: res.ghost_breaks,
        kind: GhostKind::Model,
    })
}

#[cfg(feature = "llama")]
fn confirm_completion(
    predictor: &mut ModelGhost,
    context: &str,
    shown: &str,
    hint: &CompletionHint,
) -> bool {
    predictor.confirms_completion(context, shown, hint)
}

#[cfg(not(feature = "llama"))]
fn confirm_completion(never: &mut ModelGhost, _: &str, _: &str, _: &CompletionHint) -> bool {
    match *never {}
}

#[cfg(not(feature = "llama"))]
fn model_ghost(never: &mut ModelGhost, _: &str, _: &str) -> Option<Ghost> {
    match *never {}
}

const PERSONAL_BOOST: f32 = 0.5;
const WORD_KEYS_PER_SYLLABLE: f32 = 3.0;
const WORD_ATTENTION: f32 = 0.5;
const WORD_TAIL_CHARS: usize = 3;

fn word_ghost(
    lex: &MemLexicon,
    context: &str,
    readings: &HashMap<String, Vec<Syllable>>,
    typed: &str,
    min_conf: f32,
    confirm: &mut dyn FnMut(&str, &str, &CompletionHint) -> Option<bool>,
) -> Option<Ghost> {
    use ime_core::Lexicon as _;
    let chars: Vec<char> = typed.chars().collect();
    let hint = (1..=WORD_TAIL_CHARS.min(chars.len()))
        .filter_map(|k| {
            let tail: String = chars[chars.len() - k..].iter().collect();
            let syls: Option<Vec<Syllable>> = tail
                .chars()
                .map(|c| {
                    readings
                        .get(&c.to_string())
                        .and_then(|r| r.first().copied())
                })
                .collect();
            let best = lex
                .completions(
                    &syls?,
                    &format!(
                        "{context}{}",
                        chars[..chars.len() - k].iter().collect::<String>()
                    ),
                    8,
                )
                .into_iter()
                .find(|c| c.text.starts_with(&tail))?;
            let saved = best.extra as f32 * WORD_KEYS_PER_SYLLABLE - 1.0;
            (best.conf >= min_conf && best.conf * saved > WORD_ATTENTION).then(|| CompletionHint {
                rest: best.text.chars().skip(k).collect(),
                conf: best.conf,
            })
        })
        .max_by(|a, b| a.conf.total_cmp(&b.conf))?;
    confirm(context, typed, &hint)
        .unwrap_or(true)
        .then(|| Ghost {
            text: hint.rest,
            breaks: Vec::new(),
            kind: GhostKind::Word,
        })
}

fn ghost_replay(ime: &Ime, opts: GhostOpts) -> CliResult<ExitCode> {
    use ime_core::phrases::PhraseBook;
    if opts.model && !cfg!(feature = "llama") {
        return Err(
            "評估模型的幽靈文字需要以 llama 功能編譯：cargo run -p ime-cli --features llama（或加 --no-model 只評估常用片語）"
                .into(),
        );
    }
    if !opts.phrases && !opts.model && opts.complete.is_none() {
        return Err("--no-phrases 和 --no-model 不能同時使用（除非加 --complete）".into());
    }
    let events = open_history()?.events()?;
    let readings = ime.lex.word_readings();
    #[cfg(feature = "llama")]
    let mut predictor = if opts.model {
        Some(load_predictor()?)
    } else {
        None
    };
    #[cfg(not(feature = "llama"))]
    let mut predictor: Option<ModelGhost> = None;
    let mut tally = GhostTally::default();
    let mut skipped = 0usize;
    let mut rows = String::new();
    let mut seen: Vec<String> = Vec::new();
    let mut counts: HashMap<String, f32> = HashMap::new();
    let mut last: HashMap<String, (u64, String)> = HashMap::new();
    let started = std::time::Instant::now();

    for (ts, ev) in events {
        let HistoryEvent::Committed { program, words } = ev else {
            continue;
        };
        let want = words.concat();
        let personal = {
            (!counts.is_empty()).then(|| {
                ime.lex.with_boost(
                    counts
                        .iter()
                        .map(|(w, &n): (&String, &f32)| (w.clone(), n.ln_1p() * PERSONAL_BOOST))
                        .collect(),
                )
            })
        };
        let lex_now: &MemLexicon = personal.as_ref().unwrap_or(&ime.lex);
        for w in &words {
            *counts.entry(w.clone()).or_default() += 1.0;
        }
        let book = if opts.phrases {
            PhraseBook::new(&seen)
        } else {
            PhraseBook::default()
        };
        seen.push(want.clone());
        if want.chars().count() < 2 {
            continue;
        }
        let Some(keys) = char_keys(&words, &readings) else {
            skipped += 1;
            continue;
        };
        let context = last
            .get(&program)
            .filter(|(at, _)| ts.saturating_sub(*at) <= REPLAY_CONTEXT_SECS)
            .map(|(_, t)| t.clone())
            .unwrap_or_default();
        let chars: Vec<(char, usize)> = want.chars().zip(keys).collect();
        let saved = tally.sentence(&chars, |typed| {
            if let Some(text) = book.predict(&format!("{context}{typed}")) {
                return Some(Ghost {
                    text,
                    breaks: Vec::new(),
                    kind: GhostKind::Phrase,
                });
            }
            let word = |pred: &mut Option<ModelGhost>| {
                let min = opts.complete?;
                word_ghost(lex_now, &context, &readings, typed, min, &mut |c, t, h| {
                    Some(confirm_completion(pred.as_mut()?, c, t, h))
                })
            };
            if opts.complete_first
                && let Some(g) = word(&mut predictor)
            {
                return Some(g);
            }
            let from_model = predictor
                .as_mut()
                .and_then(|p| model_ghost(p, &context, typed));
            from_model.or_else(|| word(&mut predictor))
        });
        let total: usize = chars.iter().map(|&(_, k)| k).sum();
        rows.push_str(&format!("{saved}\t{total}\n"));
        last.insert(program, (ts, want));
        if opts.first.is_some_and(|n| tally.sentences >= n) {
            break;
        }
    }

    let t = &tally;
    if t.asked == 0 {
        return Err("輸入紀錄裡沒有可評估的句子".into());
    }
    let pct = |a: usize, b: usize| a as f64 * 100.0 / b.max(1) as f64;
    let mut out = BufWriter::new(io::stdout().lock());
    let threshold = {
        #[cfg(feature = "llama")]
        {
            predictor.as_ref().map(|p| {
                let c = p.config();
                format!(
                    "，模型門檻 {}、最多 {} 字",
                    c.ghost_min_prob, c.ghost_max_chars
                )
            })
        }
        #[cfg(not(feature = "llama"))]
        {
            None::<String>
        }
    };
    writeln!(
        out,
        "幽靈文字{}：{} 句、{} 字、{} 鍵，詢問 {} 次，平均每次 {:.1} ms，找不到讀音而略過 {skipped} 句",
        threshold.unwrap_or_default(),
        t.sentences,
        t.chars,
        t.keys,
        t.asked,
        started.elapsed().as_secs_f64() * 1000.0 / t.asked as f64
    )?;
    for (label, src, on) in [
        ("常用片語", &t.phrase, opts.phrases),
        ("語言模型", &t.model, opts.model),
        ("詞中補全", &t.word, opts.complete.is_some()),
    ] {
        if !on {
            continue;
        }
        let useless = src.shown - src.exact - src.partial;
        let (lo, hi) = bench::wilson(src.exact, src.shown);
        writeln!(
            out,
            "  {label}：顯示 {}/{}（{:.1}%）；整段正確 {:.1}%（95% 信賴區間 {lo:.1}–{hi:.1}），只有前幾個詞正確 {:.1}%，首字正確 {:.1}%；省 {} 字、{} 鍵；無用提示 {useless} 次（每百字 {:.1} 次）",
            src.shown,
            t.asked,
            pct(src.shown, t.asked),
            pct(src.exact, src.shown),
            pct(src.partial, src.shown),
            pct(src.first, src.shown),
            src.saved_chars,
            src.saved_keys,
            pct(useless, t.chars)
        )?;
    }
    let saved_chars = t.phrase.saved_chars + t.word.saved_chars + t.model.saved_chars;
    let saved_keys = t.phrase.saved_keys + t.word.saved_keys + t.model.saved_keys;
    let useless: usize = [&t.phrase, &t.word, &t.model]
        .iter()
        .map(|s| s.shown - s.exact - s.partial)
        .sum();
    writeln!(
        out,
        "合計：省下 {saved_chars}/{} 字（{:.1}%）、淨省 {saved_keys}/{} 鍵（{:.1}%，已扣掉接受用的 {} 次右鍵）；無用提示每百字 {:.1} 次",
        t.chars,
        pct(saved_chars, t.chars),
        t.keys,
        pct(saved_keys, t.keys),
        t.presses,
        pct(useless, t.chars)
    )?;
    out.flush()?;
    if let Some(path) = opts.out {
        std::fs::write(path, rows)?;
    }
    Ok(ExitCode::SUCCESS)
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
mod tests {
    use super::*;

    #[test]
    fn sentences_turn_back_into_dachen_keys() {
        let lex = MemLexicon::from_tsv(
            "你\tㄋㄧˇ\t10\n他\tㄊㄚ\t10\n吃\tㄔ\t10\n飯\tㄈㄢˋ\t10\n了\tㄌㄜ˙\t10\n銀行\tㄧㄣˊ ㄏㄤˊ\t5\n",
        )
        .unwrap();
        let readings = lex.word_readings();
        let words = |w: &[&str]| -> Vec<String> { w.iter().map(|s| s.to_string()).collect() };
        assert_eq!(
            sentence_keys(&words(&["你", "吃飯了"]), &readings).as_deref(),
            Some("su3t z04xk7")
        );
        assert_eq!(
            sentence_keys(&words(&["他", "銀行"]), &readings).as_deref(),
            Some("w8 up6c;6")
        );
        assert_eq!(sentence_keys(&words(&["她"]), &readings), None);
    }

    fn ghost(text: &str, breaks: &[usize], phrase: bool) -> Option<Ghost> {
        Some(Ghost {
            text: text.into(),
            breaks: breaks.to_vec(),
            kind: if phrase {
                GhostKind::Phrase
            } else {
                GhostKind::Model
            },
        })
    }

    fn keyed(text: &str) -> Vec<(char, usize)> {
        text.chars().map(|c| (c, 3)).collect()
    }

    #[test]
    fn ghost_tally_accepts_exact_ghosts_whole_and_others_word_by_word() {
        let mut t = GhostTally::default();
        let saved = t.sentence(&keyed("今天天氣很好喔"), |typed| match typed {
            "今" => ghost("天天", &[1], true),
            "今天天" => ghost("氣真不錯", &[1, 2], false),
            "今天天氣" => ghost("很好吧", &[2], false),
            "今天天氣很好" => ghost("嗎", &[], false),
            _ => None,
        });
        assert_eq!(saved, 5 + 2 + 5);
        assert_eq!(
            t,
            GhostTally {
                sentences: 1,
                chars: 7,
                keys: 21,
                asked: 4,
                presses: 3,
                phrase: GhostSource {
                    shown: 1,
                    exact: 1,
                    partial: 0,
                    first: 1,
                    saved_chars: 2,
                    saved_keys: 5,
                },
                word: GhostSource::default(),
                model: GhostSource {
                    shown: 3,
                    exact: 0,
                    partial: 2,
                    first: 2,
                    saved_chars: 3,
                    saved_keys: 7,
                },
            }
        );
    }

    #[test]
    fn char_keys_count_the_dachen_keys_of_each_character() {
        let lex = MemLexicon::from_tsv("你\tㄋㄧˇ\t10\n吃飯\tㄔ ㄈㄢˋ\t10\n").unwrap();
        let readings = lex.word_readings();
        let words = vec!["你".to_string(), "吃飯".to_string()];
        assert_eq!(char_keys(&words, &readings), Some(vec![3, 2, 3]));
    }
}
