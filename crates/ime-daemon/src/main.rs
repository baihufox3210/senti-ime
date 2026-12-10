mod config;

use ime_core::llm::LlmResult;
use ime_core::phrases::PhraseBook;
use ime_core::privacy;
use ime_core::segment::Costs;
use ime_core::syllable::{Syllable, Tone};
use ime_core::{Dachen, Effect, Engine, EngineConfig, EnglishLexicon, MemLexicon};
use ime_history::{FileStore, HistoryEvent, PrivacyPolicy, Recorder};
use ime_platform::{FileKeyStore, harden_process, paths, transport};
use ime_predictor::{
    LanguageModel, ModelSource, NullModel, Predictor, PredictorConfig, PredictorHandle,
    PredictorWorker,
};
use ime_protocol::{
    Action, AdminReply, AdminReq, CtxId, Frame, MAX_WORDS, ShellMsg, WordInfo, caps, read_frame,
    write_frame,
};
use std::collections::HashMap;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const SAMPLE_LEX: &str = include_str!("../../../data/zh/lexicon.sample.tsv");
const SAMPLE_EN: &str = include_str!("../../../data/en/words.sample.txt");

const SAMPLE_DATA_NOTICE: &str = "目前使用的是內建範例詞庫，只有幾十個詞，幾乎無法正常輸入。請執行 scripts/fetch_lexicon.sh 安裝完整詞庫，或改用安裝套件。";
const HISTORY_OFF_NOTICE: &str = "輸入紀錄已停用（無法取得金鑰或開啟紀錄檔），個人詞頻不會累積。原因請看 journalctl --user -u senti-ime-daemon。";
const FIRST_RUN_TIP: &str = "Senti 注音快速說明：按 ↓ 開啟選字；Tab 切換中英；Ctrl 加標點鍵輸入全形標點；大寫字母強制英文。";
const TIPS_MARKER: &str = "tips-shown";
const CONFIG_FILE: &str = "config";
const WEIGHTS_FILE: &str = "weights.tsv";

const BOOST_SCALE: f32 = 0.5;
const BIGRAM_SCALE: f32 = 1.0;
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const REFRESH_EVERY: u32 = 20;
const MAX_CONNECTIONS: usize = 32;
const LLM_IDLE_SECS: u64 = 300;
const PRUNE_CHECK: Duration = Duration::from_secs(600);
const PRUNE_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const ADMIN_TIMEOUT: Duration = Duration::from_secs(10);
const WORD_MAX_CHARS: usize = 6;
#[cfg(feature = "llama")]
const MODEL_FILE: &str = "models/model.gguf";

const USAGE: &str = "\
用法：senti-ime-daemon [選項]

  --lexicon FILE      中文詞庫（預設在資料目錄找 lexicon.tsv，找不到用內建範例）
  --bigram FILE       語料詞 bigram 加分（預設在資料目錄找 bigram.tsv，找不到就不用）
  --english FILE      英文字表（預設在資料目錄找 english.txt，找不到用內建範例）
  --model FILE        GGUF 語言模型（需 llama 功能；也可用 IME_LLAMA_MODEL，
                      預設在資料目錄找 models/model.gguf）
  --llm-threads N     語言模型使用的執行緒數
  --gpu-layers N      放到顯卡的模型層數（需 vulkan 功能，預設全部，0 為只用 CPU）
  --llm-idle SECS     閒置多少秒後卸載語言模型以釋放記憶體，打字時自動重新載入
                      （預設 300，0 為不卸載）
  --endpoint PATH     IPC 位址
  --no-llm            停用語言模型
  --no-history        停用輸入紀錄
  --no-harden         不關閉 core dump 與 ptrace（方便除錯）
  -h, --help          顯示說明";

macro_rules! log {
    ($($t:tt)*) => {
        eprintln!("[senti-ime] {}", format_args!($($t)*))
    };
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Args {
    lexicon: Option<PathBuf>,
    bigram: Option<PathBuf>,
    english: Option<PathBuf>,
    model: Option<PathBuf>,
    llm_threads: Option<i32>,
    gpu_layers: Option<u32>,
    llm_idle: Option<u64>,
    endpoint: Option<String>,
    no_llm: bool,
    no_history: bool,
    no_harden: bool,
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Args>, String> {
    let mut a = Args::default();
    let mut it = args.into_iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{flag} 需要參數"));
        match flag.as_str() {
            "--lexicon" => a.lexicon = Some(value()?.into()),
            "--bigram" => a.bigram = Some(value()?.into()),
            "--english" => a.english = Some(value()?.into()),
            "--model" => a.model = Some(value()?.into()),
            "--endpoint" => a.endpoint = Some(value()?),
            "--llm-threads" => {
                let v = value()?;
                a.llm_threads = Some(
                    v.parse()
                        .ok()
                        .filter(|n: &i32| *n > 0)
                        .ok_or_else(|| format!("--llm-threads 需要正整數：{v}"))?,
                );
            }
            "--gpu-layers" => {
                let v = value()?;
                a.gpu_layers = Some(
                    v.parse()
                        .map_err(|_| format!("--gpu-layers 需要非負整數：{v}"))?,
                );
            }
            "--llm-idle" => {
                let v = value()?;
                a.llm_idle = Some(
                    v.parse()
                        .map_err(|_| format!("--llm-idle 需要非負整數秒數：{v}"))?,
                );
            }
            "--no-llm" => a.no_llm = true,
            "--no-history" => a.no_history = true,
            "--no-harden" => a.no_harden = true,
            "-h" | "--help" => return Ok(None),
            other => return Err(format!("未知參數：{other}\n\n{USAGE}")),
        }
    }
    Ok(Some(a))
}

fn invalid(what: &str, e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{what}格式錯誤：{e}"))
}

fn load_text(explicit: Option<&Path>, name: &str, fallback: &str) -> io::Result<(String, bool)> {
    let Some(path) = explicit
        .map(Path::to_path_buf)
        .or_else(|| paths::find_data(name))
    else {
        log!("找不到 {name}，使用內建範例資料");
        return Ok((fallback.to_string(), true));
    };
    std::fs::read_to_string(&path)
        .map(|text| (text, false))
        .map_err(|e| io::Error::new(e.kind(), format!("讀取 {} 失敗：{e}", path.display())))
}

/// Corpus word-pair bonuses are optional: without `bigram.tsv` the decoder uses only the user's
/// own pairs. A file that is present but malformed is an error, like a malformed lexicon.
fn with_corpus_bigrams(lex: MemLexicon, explicit: Option<&Path>) -> io::Result<MemLexicon> {
    let Some(path) = explicit
        .map(Path::to_path_buf)
        .or_else(|| paths::find_data("bigram.tsv"))
    else {
        log!("找不到 bigram.tsv，不使用語料詞組搭配");
        return Ok(lex);
    };
    let text = std::fs::read_to_string(&path)
        .map_err(|e| io::Error::new(e.kind(), format!("讀取 {} 失敗：{e}", path.display())))?;
    lex.with_corpus_bigrams_tsv(&text)
        .map_err(|e| invalid("語料詞組搭配", e))
}

fn take_first_run_tip(dir: &Path) -> Option<String> {
    let marker = dir.join(TIPS_MARKER);
    if marker.exists() {
        return None;
    }
    std::fs::create_dir_all(dir).ok()?;
    std::fs::write(&marker, b"").ok()?;
    Some(FIRST_RUN_TIP.to_string())
}

fn boosted(base: &MemLexicon, rec: &mut Recorder) -> MemLexicon {
    let lex = match rec.lexicon_boost(BOOST_SCALE) {
        Ok(boost) => base.with_boost(boost),
        Err(e) => {
            log!("讀取個人詞頻失敗，暫不套用：{e}");
            base.clone()
        }
    };
    let lex = match rec.bigram_boost(BIGRAM_SCALE) {
        Ok(pairs) => lex.with_bigrams(pairs),
        Err(e) => {
            log!("讀取個人詞組搭配失敗，暫不套用：{e}");
            lex
        }
    };
    match rec.learned_words() {
        Ok(words) => lex.with_user_words(&words),
        Err(e) => {
            log!("讀取自動學到的詞失敗，暫不套用：{e}");
            lex
        }
    }
}

fn open_history() -> Option<Recorder> {
    let path = paths::data_dir().join(ime_history::FILE_NAME);
    let key = match FileKeyStore::new(paths::config_dir().join("keys"))
        .get_or_create(ime_history::KEY_NAME)
    {
        Ok(k) => k,
        Err(e) => {
            log!("無法取得紀錄金鑰，本次停用輸入紀錄：{e}");
            return None;
        }
    };
    let store = match FileStore::open(path.clone(), &key) {
        Ok(s) => s,
        Err(e) => {
            log!(
                "無法開啟輸入紀錄 {}，本次停用輸入紀錄（檔案未修改）：{e}",
                path.display()
            );
            return None;
        }
    };
    let mut rec = Recorder::new(PrivacyPolicy::default(), Box::new(store));
    if let Err(e) = rec.prune() {
        log!("清理過期紀錄失敗：{e}");
    }
    match rec.verify() {
        Ok(i) if !i.is_intact() => log!(
            "輸入紀錄完整性異常：損壞 {}、缺漏 {}、順序錯亂 {}",
            i.corrupted,
            i.missing,
            i.out_of_order
        ),
        Ok(_) => {}
        Err(e) => log!("檢查輸入紀錄失敗：{e}"),
    }
    Some(rec)
}

fn load_model(args: &Args) -> Box<dyn LanguageModel> {
    if args.no_llm {
        return Box::new(NullModel);
    }
    #[cfg(feature = "llama")]
    {
        use ime_predictor::llama::{LlamaConfig, LlamaModel};
        let path = args
            .model
            .clone()
            .or_else(|| std::env::var_os("IME_LLAMA_MODEL").map(PathBuf::from))
            .or_else(|| paths::find_data(MODEL_FILE));
        match path {
            Some(p) => {
                let mut cfg = LlamaConfig::new(&p);
                if let Some(n) = args.llm_threads {
                    cfg.n_threads = n;
                }
                if let Some(n) = args.gpu_layers {
                    cfg.n_gpu_layers = n;
                }
                let loaded = LlamaModel::load(&cfg).or_else(|e| {
                    if cfg.n_gpu_layers == 0 {
                        return Err(e);
                    }
                    log!("用顯卡載入模型失敗，改用 CPU：{e}");
                    cfg.n_gpu_layers = 0;
                    LlamaModel::load(&cfg)
                });
                match loaded {
                    Ok(m) => {
                        log!("語言模型：{}（{}）", p.display(), m.device());
                        return Box::new(m);
                    }
                    Err(e) => log!("載入模型 {} 失敗，停用語言模型：{e}", p.display()),
                }
            }
            None => log!("找不到語言模型檔，停用語言模型"),
        }
    }
    #[cfg(not(feature = "llama"))]
    if args.model.is_some() || args.llm_threads.is_some() || args.gpu_layers.is_some() {
        log!("此版本未啟用 llama 功能，忽略 --model / --llm-threads / --gpu-layers");
    }
    Box::new(NullModel)
}

struct Reloader(Args);

impl ModelSource for Reloader {
    fn load(&mut self) -> Option<Box<dyn LanguageModel>> {
        log!("重新載入語言模型");
        let model = load_model(&self.0);
        (model.name() != NullModel.name()).then_some(model)
    }

    fn unloaded(&mut self) {
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        // SAFETY: malloc_trim 只把 glibc 空閒的 heap 還給系統，不影響仍在使用的記憶體。
        unsafe {
            libc::malloc_trim(0);
        }
        log!("閒置中，已卸載語言模型");
    }
}

fn bind(endpoint: &str) -> io::Result<transport::Listener> {
    if transport::connect(endpoint).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!("{endpoint} 已有 daemon 在執行"),
        ));
    }
    transport::bind(endpoint)
}

type Writer = Arc<Mutex<transport::Stream>>;

struct Route {
    writer: Writer,
    external: CtxId,
}

struct Shared {
    engine: Mutex<Engine>,
    routes: Mutex<HashMap<CtxId, Route>>,
    next_ctx: AtomicU64,
    predictor: PredictorHandle,
    history: Option<Sender<HistoryMsg>>,
    notices: Mutex<Vec<String>>,
    config: Option<ConfigWatch>,
}

struct ConfigWatch {
    path: PathBuf,
    weights_path: PathBuf,
    base: MemLexicon,
    state: Mutex<(config::Settings, Option<SystemTime>)>,
    weights: Mutex<(Arc<config::Weights>, Option<SystemTime>)>,
}

impl ConfigWatch {
    fn new(path: PathBuf, base: MemLexicon) -> (Self, config::Settings, Vec<String>) {
        let weights_path = path.with_file_name(WEIGHTS_FILE);
        let stamp = modified(&path);
        let (settings, mut problems) = config::load(&path);
        let (weights, weight_problems) = config::load_weights(&weights_path);
        problems.extend(
            weight_problems
                .into_iter()
                .map(|p| format!("{WEIGHTS_FILE}：{p}")),
        );
        let watch = ConfigWatch {
            weights: Mutex::new((Arc::new(weights), modified(&weights_path))),
            weights_path,
            path,
            base,
            state: Mutex::new((settings, stamp)),
        };
        (watch, settings, problems)
    }

    fn tuned(&self, base: &MemLexicon) -> MemLexicon {
        let settings = lock(&self.state).0;
        let weights = lock(&self.weights).0.clone();
        base.with_exact_tones(!settings.wrong_tones)
            .with_weights((*weights).clone())
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn reload_settings(shared: &Shared) {
    let Some(watch) = &shared.config else {
        return;
    };
    let mut changed = false;

    let stamp = modified(&watch.weights_path);
    let mut weights = lock(&watch.weights);
    if weights.1 != stamp {
        weights.1 = stamp;
        let (new, problems) = config::load_weights(&watch.weights_path);
        for p in &problems {
            log!("{WEIGHTS_FILE}：{p}");
        }
        log!("套用新的詞頻加權：{} 個詞", new.len());
        weights.0 = Arc::new(new);
        changed = true;
    }
    drop(weights);

    let stamp = modified(&watch.path);
    let mut state = lock(&watch.state);
    if state.1 != stamp {
        state.1 = stamp;
        let (new, problems) = config::load(&watch.path);
        for p in &problems {
            log!("設定檔：{p}");
        }
        if new != state.0 {
            let old = std::mem::replace(&mut state.0, new);
            log!(
                "套用新設定：聲調容錯 {}、鍵盤鄰近鍵容錯 {}",
                on_off(new.wrong_tones),
                on_off(new.typo_fixing)
            );
            if old.typo_fixing != new.typo_fixing {
                lock(&shared.engine).set_typo_fix(new.typo_fixing);
            }
            changed |= old.wrong_tones != new.wrong_tones;
        }
    }
    drop(state);

    if changed {
        let queued = shared
            .history
            .as_ref()
            .is_some_and(|tx| tx.send(HistoryMsg::Refresh).is_ok());
        if !queued {
            lock(&shared.engine).set_lexicon(Arc::new(watch.tuned(&watch.base)));
        }
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "開" } else { "關" }
}

enum HistoryMsg {
    Effect(Effect),
    Admin(AdminReq, Sender<AdminReply>),
    Refresh,
}

fn normalize_word(base: &MemLexicon, zhuyin: &str, text: &str) -> Result<(String, String), String> {
    let text = text.trim();
    let n = text.chars().count();
    if n == 0 || n > WORD_MAX_CHARS {
        return Err(format!("詞必須是 1 到 {WORD_MAX_CHARS} 個字"));
    }
    if text.chars().any(|c| c.is_ascii() || c.is_whitespace()) {
        return Err("詞只能包含中文字".to_string());
    }
    let syls: Vec<Syllable> = if zhuyin.trim().is_empty() {
        base.readings(text)
            .ok_or_else(|| "詞庫裡找不到其中某個字的讀音，請自行填寫注音".to_string())?
    } else {
        zhuyin
            .split_whitespace()
            .map(|s| {
                Syllable::parse(s)
                    .filter(Syllable::is_valid)
                    .map(|y| {
                        if y.is_pending() {
                            y.with_tone(Tone::T1)
                        } else {
                            y
                        }
                    })
                    .ok_or_else(|| format!("注音「{s}」無效"))
            })
            .collect::<Result<_, _>>()?
    };
    if syls.len() != n {
        return Err(format!("注音有 {} 個音節，但詞有 {n} 個字", syls.len()));
    }
    let zhuyin: Vec<String> = syls.iter().map(ToString::to_string).collect();
    Ok((zhuyin.join(" "), text.to_string()))
}

fn admin(base: &MemLexicon, rec: &mut Recorder, req: AdminReq) -> (AdminReply, bool) {
    let done = |r: io::Result<()>| match r {
        Ok(()) => (AdminReply::Done, true),
        Err(e) => (AdminReply::Error(e.to_string()), false),
    };
    match req {
        AdminReq::ListWords => match rec.user_words() {
            Ok(mut words) => {
                words.sort_by(|a, b| b.manual.cmp(&a.manual).then(b.count.cmp(&a.count)));
                let total = words.len() as u32;
                let words = words
                    .into_iter()
                    .take(MAX_WORDS)
                    .map(|w| WordInfo {
                        zhuyin: w.zhuyin,
                        text: w.text,
                        count: w.count,
                        manual: w.manual,
                    })
                    .collect();
                (AdminReply::Words { total, words }, false)
            }
            Err(e) => (AdminReply::Error(e.to_string()), false),
        },
        AdminReq::ForgetWord { text } => done(rec.forget_word(text.trim())),
        AdminReq::AddWord { zhuyin, text } => match normalize_word(base, &zhuyin, &text) {
            Ok((zhuyin, text)) => done(rec.add_word(&zhuyin, &text)),
            Err(msg) => (AdminReply::Error(msg), false),
        },
        AdminReq::ForgetLearned => done(rec.forget_learned()),
        AdminReq::ClearHistory => done(rec.wipe()),
    }
}

fn ask_history(shared: &Shared, req: AdminReq) -> AdminReply {
    let Some(tx) = &shared.history else {
        return AdminReply::Error("輸入紀錄已停用".to_string());
    };
    let (reply_tx, reply_rx) = mpsc::channel();
    if tx.send(HistoryMsg::Admin(req, reply_tx)).is_err() {
        return AdminReply::Error("輸入紀錄無法使用".to_string());
    }
    reply_rx
        .recv_timeout(ADMIN_TIMEOUT)
        .unwrap_or_else(|_| AdminReply::Error("輸入紀錄沒有回應".to_string()))
}

fn to_event(eff: Effect) -> Option<(HistoryEvent, bool)> {
    Some(match eff {
        Effect::Llm(_) => return None,
        Effect::Committed {
            program,
            words,
            record,
            ..
        } => (HistoryEvent::Committed { program, words }, record),
        Effect::CandidateChosen {
            program,
            zhuyin,
            chosen,
            record,
            ..
        } => (
            HistoryEvent::CandidateChosen {
                program,
                zhuyin,
                chosen,
            },
            record,
        ),
        Effect::LangToggled {
            program,
            to_english,
            record,
            ..
        } => (
            HistoryEvent::LangToggled {
                program,
                to_english,
            },
            record,
        ),
        Effect::AutoCorrectionReverted {
            program,
            from,
            to,
            record,
            ..
        } => (
            HistoryEvent::AutoCorrectionReverted { program, from, to },
            record,
        ),
        Effect::WordLearned {
            program,
            zhuyin,
            text,
            record,
            ..
        } => (
            HistoryEvent::WordLearned {
                program,
                zhuyin,
                text,
            },
            record,
        ),
    })
}

fn dispatch(shared: &Shared, effects: Vec<Effect>) {
    for eff in effects {
        match eff {
            Effect::Llm(job) => shared.predictor.submit(job),
            other => {
                if let Some(tx) = &shared.history {
                    tx.send(HistoryMsg::Effect(other)).ok();
                }
            }
        }
    }
}

fn serve(shared: &Shared, stream: transport::Stream) -> io::Result<()> {
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let writer: Writer = Arc::new(Mutex::new(stream.try_clone()?));
    let mut reader = BufReader::new(stream);
    let mut ids: HashMap<CtxId, CtxId> = HashMap::new();
    let mut announced = 0;
    let result = (|| -> io::Result<()> {
        loop {
            let (id, mut msg) = match read_frame(&mut reader)? {
                Frame::Request { id, msg } => (id, msg),
                Frame::Admin { id, req } => {
                    let reply = ask_history(shared, req);
                    write_frame(&mut *lock(&writer), &Frame::AdminReply { id, reply })?;
                    continue;
                }
                _ => continue,
            };
            let external = msg.ctx();
            let ctx = *ids
                .entry(external)
                .or_insert_with(|| shared.next_ctx.fetch_add(1, Ordering::Relaxed));
            *msg.ctx_mut() = ctx;
            if matches!(msg, ShellMsg::FocusIn { .. }) {
                reload_settings(shared);
            }
            match msg {
                ShellMsg::Destroy { .. } => {
                    ids.remove(&external);
                    lock(&shared.routes).remove(&ctx);
                    shared.predictor.cancel(ctx);
                }
                ShellMsg::FocusOut { .. } => shared.predictor.cancel(ctx),
                _ => {
                    lock(&shared.routes).insert(
                        ctx,
                        Route {
                            writer: Arc::clone(&writer),
                            external,
                        },
                    );
                }
            }
            let visible = matches!(
                &msg,
                ShellMsg::FocusIn { caps: c, program, .. }
                    if (c | privacy::caps_for(program))
                        & (caps::PASSWORD | caps::SENSITIVE | caps::TERMINAL)
                        == 0
            );
            let (mut resp, effects) = {
                let mut engine = lock(&shared.engine);
                let resp = engine.handle(msg);
                (resp, engine.take_effects())
            };
            if visible {
                let notices = lock(&shared.notices);
                resp.actions
                    .extend(notices[announced..].iter().cloned().map(Action::Notice));
                announced = notices.len();
            }
            write_frame(&mut *lock(&writer), &Frame::Response { id, resp })?;
            dispatch(shared, effects);
        }
    })();
    lock(&shared.routes).retain(|_, r| !Arc::ptr_eq(&r.writer, &writer));
    let mut engine = lock(&shared.engine);
    for ctx in ids.into_values() {
        shared.predictor.cancel(ctx);
        engine.handle(ShellMsg::Destroy { ctx });
    }
    result
}

fn apply_result(shared: &Shared, res: LlmResult) {
    let ctx = res.ctx;
    let (actions, effects) = {
        let mut engine = lock(&shared.engine);
        let actions = engine.apply_llm(res);
        (actions, engine.take_effects())
    };
    dispatch(shared, effects);
    let Some(actions) = actions else {
        return;
    };
    let route = lock(&shared.routes)
        .get(&ctx)
        .map(|r| (Arc::clone(&r.writer), r.external));
    if let Some((w, external)) = route
        && let Err(e) = write_frame(
            &mut *lock(&w),
            &Frame::Push {
                ctx: external,
                actions,
            },
        )
    {
        log!("推送 LLM 結果失敗：{e}");
    }
}

fn refresh(shared: &Shared, base: &MemLexicon, rec: &mut Recorder) {
    let lex = match &shared.config {
        Some(watch) => boosted(&watch.tuned(base), rec),
        None => boosted(base, rec),
    };
    let reverted = rec.reverted_corrections().unwrap_or_else(|e| {
        log!("讀取被退回的自動更正失敗，暫不套用：{e}");
        HashMap::new()
    });
    let phrases = rec.sentences().map_or_else(
        |e| {
            log!("讀取常用片語失敗，暫不套用：{e}");
            PhraseBook::default()
        },
        |s| PhraseBook::new(&s),
    );
    let mut engine = lock(&shared.engine);
    engine.set_lexicon(Arc::new(lex));
    engine.set_reverted_corrections(reverted);
    engine.set_phrases(phrases);
}

fn history_worker(
    shared: &Shared,
    open: impl FnOnce() -> Option<Recorder>,
    base: MemLexicon,
    rx: Receiver<HistoryMsg>,
) {
    let Some(mut rec) = open() else {
        lock(&shared.notices).push(HISTORY_OFF_NOTICE.to_string());
        return;
    };
    refresh(shared, &base, &mut rec);
    let mut since_refresh = 0;
    let mut last_prune = Instant::now();
    loop {
        match rx.recv_timeout(PRUNE_CHECK) {
            Ok(HistoryMsg::Admin(req, reply)) => {
                let (resp, changed) = admin(&base, &mut rec, req);
                if changed {
                    since_refresh = 0;
                    refresh(shared, &base, &mut rec);
                }
                reply.send(resp).ok();
            }
            Ok(HistoryMsg::Refresh) => {
                since_refresh = 0;
                refresh(shared, &base, &mut rec);
            }
            Ok(HistoryMsg::Effect(eff)) => {
                let Some((ev, record)) = to_event(eff) else {
                    continue;
                };
                let learned = matches!(ev, HistoryEvent::WordLearned { .. });
                match rec.record(&ev, record) {
                    Ok(true) if learned => since_refresh = REFRESH_EVERY,
                    Ok(true) => since_refresh += 1,
                    Ok(false) => {}
                    Err(e) => log!("寫入輸入紀錄失敗：{e}"),
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if last_prune.elapsed() >= PRUNE_INTERVAL {
            last_prune = Instant::now();
            if let Err(e) = rec.prune() {
                log!("清理過期紀錄失敗：{e}");
            }
            since_refresh = REFRESH_EVERY;
        }
        if since_refresh >= REFRESH_EVERY {
            since_refresh = 0;
            refresh(shared, &base, &mut rec);
        }
    }
}

struct ConnGuard(Arc<AtomicUsize>);

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn run(args: Args) -> io::Result<()> {
    if args.no_harden || cfg!(debug_assertions) {
        log!("未啟用行程保護（core dump / ptrace）");
    } else if let Err(e) = harden_process() {
        log!("啟用行程保護失敗：{e}");
    }

    let (english_src, sample_english) =
        load_text(args.english.as_deref(), "english.txt", SAMPLE_EN)?;
    let english =
        Arc::new(EnglishLexicon::from_list(&english_src).map_err(|e| invalid("英文字表", e))?);
    let (lexicon_src, sample_lexicon) =
        load_text(args.lexicon.as_deref(), "lexicon.tsv", SAMPLE_LEX)?;
    let lexicon = MemLexicon::from_tsv(&lexicon_src).map_err(|e| invalid("中文詞庫", e))?;
    let lexicon = with_corpus_bigrams(lexicon, args.bigram.as_deref())?;
    let (watch, settings, problems) =
        ConfigWatch::new(paths::config_dir().join(CONFIG_FILE), lexicon.clone());
    for p in &problems {
        log!("設定檔：{p}");
    }
    let base = watch.tuned(&lexicon);

    let mut notices = Vec::new();
    if sample_lexicon || sample_english {
        notices.push(SAMPLE_DATA_NOTICE.to_string());
    }
    if !problems.is_empty() {
        notices.push(format!(
            "設定檔有 {} 個問題，已忽略：{}",
            problems.len(),
            problems[0]
        ));
    }
    notices.extend(take_first_run_tip(&paths::data_dir()));

    let model = load_model(&args);
    let cfg = EngineConfig {
        enable_llm: model.name() != NullModel.name(),
        costs: Costs {
            typo_fix: settings.typo_fixing,
            ..Costs::default()
        },
        ..EngineConfig::default()
    };
    log!("詞庫 {} 筆，語言模型：{}", base.len(), model.name());

    let uses_llm = cfg.enable_llm;
    let engine = Engine::new(Box::new(Dachen), Arc::new(base.clone()), english, cfg);
    let idle = Duration::from_secs(args.llm_idle.unwrap_or(LLM_IDLE_SECS));
    let predictor = Predictor::new(model, PredictorConfig::default());
    let worker = if uses_llm && !idle.is_zero() {
        PredictorWorker::spawn_unloading(predictor, idle, Box::new(Reloader(args.clone())))
    } else {
        PredictorWorker::spawn(predictor)
    };
    let (history_tx, history_rx) = if args.no_history {
        log!("已停用輸入紀錄");
        (None, None)
    } else {
        let (tx, rx) = mpsc::channel();
        (Some(tx), Some(rx))
    };
    let shared = Arc::new(Shared {
        engine: Mutex::new(engine),
        routes: Mutex::new(HashMap::new()),
        next_ctx: AtomicU64::new(1),
        predictor: worker.handle(),
        history: history_tx,
        notices: Mutex::new(notices),
        config: Some(watch),
    });

    {
        let shared = Arc::clone(&shared);
        thread::Builder::new()
            .name("llm-results".into())
            .spawn(move || {
                while let Ok(res) = worker.results().recv() {
                    apply_result(&shared, res);
                }
            })?;
    }
    if let Some(rx) = history_rx {
        let shared = Arc::clone(&shared);
        thread::Builder::new()
            .name("history".into())
            .spawn(move || history_worker(&shared, open_history, base, rx))?;
    }

    let endpoint = args.endpoint.unwrap_or_else(paths::ipc_endpoint);
    let listener = bind(&endpoint)?;
    log!("監聽 {endpoint}");
    let active = Arc::new(AtomicUsize::new(0));
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                    log!("連線數已達上限 {MAX_CONNECTIONS}，拒絕新連線");
                    continue;
                }
                active.fetch_add(1, Ordering::SeqCst);
                let guard = ConnGuard(Arc::clone(&active));
                let shared = Arc::clone(&shared);
                let spawned = thread::Builder::new().name("conn".into()).spawn(move || {
                    let _guard = guard;
                    if let Err(e) = serve(&shared, stream)
                        && e.kind() != io::ErrorKind::UnexpectedEof
                    {
                        log!("連線結束：{e}");
                    }
                });
                if let Err(e) = spawned {
                    log!("建立連線執行緒失敗：{e}");
                }
            }
            Err(e) => log!("接受連線失敗：{e}"),
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(Some(a)) => a,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ime_core::Lexicon;
    use ime_core::llm::LlmJob;
    use ime_protocol::{Action, KeyEvent, NamedKey, Response};
    use std::os::unix::net::UnixStream;

    fn args(v: &[&str]) -> Result<Option<Args>, String> {
        parse_args(v.iter().map(|s| s.to_string()))
    }

    fn english() -> Arc<EnglishLexicon> {
        Arc::new(EnglishLexicon::from_list(SAMPLE_EN).unwrap())
    }

    #[test]
    fn parses_flags_and_values() {
        let a = args(&[
            "--lexicon",
            "a.tsv",
            "--model",
            "m.gguf",
            "--llm-threads",
            "4",
            "--gpu-layers",
            "0",
            "--llm-idle",
            "60",
            "--no-history",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(a.lexicon, Some("a.tsv".into()));
        assert_eq!(a.model, Some("m.gguf".into()));
        assert_eq!(a.llm_threads, Some(4));
        assert_eq!(a.gpu_layers, Some(0));
        assert_eq!(a.llm_idle, Some(60));
        assert!(a.no_history && !a.no_llm);
        assert_eq!(args(&["--help"]), Ok(None));
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(args(&["--endpoint"]).unwrap_err().contains("需要參數"));
        assert!(args(&["--llm-threads", "0"]).is_err());
        assert!(args(&["--llm-threads", "x"]).is_err());
        assert!(args(&["--gpu-layers", "-1"]).is_err());
        assert!(args(&["--llm-idle", "x"]).is_err());
        assert!(args(&["--bogus"]).unwrap_err().contains("未知參數"));
        assert!(args(&["--key-store", "file"]).is_err());
    }

    #[test]
    fn effects_map_to_history_events() {
        let (ev, record) = to_event(Effect::CandidateChosen {
            ctx: 1,
            program: "kate".into(),
            zhuyin: "ㄍㄢˇ".into(),
            chosen: "敢".into(),
            record: false,
        })
        .unwrap();
        assert!(!record);
        assert_eq!(
            ev,
            HistoryEvent::CandidateChosen {
                program: "kate".into(),
                zhuyin: "ㄍㄢˇ".into(),
                chosen: "敢".into(),
            }
        );
        let job = LlmJob {
            ctx: 1,
            generation: 0,
            context: String::new(),
            candidates: vec![],
            costs: vec![],
            want_prediction: false,
            completion: None,
        };
        assert!(to_event(Effect::Llm(job)).is_none());
    }

    #[test]
    fn refuses_to_steal_a_live_endpoint() {
        let dir = std::env::temp_dir().join(format!("senti-daemon-test-{}", std::process::id()));
        let ep = dir
            .join("run")
            .join("d.sock")
            .to_string_lossy()
            .into_owned();
        let _live = bind(&ep).unwrap();
        assert_eq!(bind(&ep).unwrap_err().kind(), io::ErrorKind::AddrInUse);
        std::fs::remove_dir_all(&dir).ok();
    }

    fn shared() -> (Arc<Shared>, PredictorWorker) {
        let engine = Engine::new(
            Box::new(Dachen),
            Arc::new(MemLexicon::from_tsv(SAMPLE_LEX).unwrap()),
            english(),
            EngineConfig {
                enable_llm: false,
                ..EngineConfig::default()
            },
        );
        let worker = PredictorWorker::spawn(Predictor::new(
            Box::new(NullModel),
            PredictorConfig::default(),
        ));
        let shared = Arc::new(Shared {
            engine: Mutex::new(engine),
            routes: Mutex::new(HashMap::new()),
            next_ctx: AtomicU64::new(1),
            predictor: worker.handle(),
            history: None,
            notices: Mutex::new(Vec::new()),
            config: None,
        });
        (shared, worker)
    }

    fn request(stream: &mut UnixStream, id: u32, msg: ShellMsg) -> Response {
        write_frame(stream, &Frame::Request { id, msg }).unwrap();
        match read_frame(stream).unwrap() {
            Frame::Response { id: got, resp } => {
                assert_eq!(got, id);
                resp
            }
            other => panic!("預期 Response，收到 {other:?}"),
        }
    }

    #[test]
    fn serves_a_typing_session_end_to_end() {
        let (shared, _worker) = shared();
        let (mut client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let s = Arc::clone(&shared);
        let handle = thread::spawn(move || serve(&s, server));

        request(
            &mut client,
            1,
            ShellMsg::FocusIn {
                ctx: 7,
                program: "kate".into(),
                caps: 0,
            },
        );
        assert_eq!(lock(&shared.routes).len(), 1);
        for (i, c) in "su3cl3".chars().enumerate() {
            let r = request(
                &mut client,
                10 + i as u32,
                ShellMsg::Key {
                    ctx: 7,
                    key: KeyEvent::char(c),
                },
            );
            assert!(r.handled);
        }
        let r = request(
            &mut client,
            99,
            ShellMsg::Key {
                ctx: 7,
                key: KeyEvent::named(NamedKey::Enter),
            },
        );
        assert!(r.actions.contains(&Action::Commit("你好".into())));

        drop(client);
        let err = handle.join().unwrap().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        assert!(lock(&shared.routes).is_empty());
    }

    fn spawn_client(shared: &Arc<Shared>) -> (UnixStream, thread::JoinHandle<io::Result<()>>) {
        let (client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let s = Arc::clone(shared);
        (client, thread::spawn(move || serve(&s, server)))
    }

    fn focus(stream: &mut UnixStream, id: u32, ctx: CtxId, program: &str, caps: u32) -> Response {
        request(
            stream,
            id,
            ShellMsg::FocusIn {
                ctx,
                program: program.into(),
                caps,
            },
        )
    }

    fn notices_in(r: &Response) -> Vec<&str> {
        r.actions
            .iter()
            .filter_map(|a| match a {
                Action::Notice(t) => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn notices_are_announced_once_per_connection_on_a_visible_field() {
        let (shared, _worker) = shared();
        lock(&shared.notices).push("甲".into());
        let (mut client, _handle) = spawn_client(&shared);

        assert!(notices_in(&focus(&mut client, 1, 1, "konsole", 0)).is_empty());
        assert!(notices_in(&focus(&mut client, 2, 2, "kate", caps::PASSWORD)).is_empty());
        assert_eq!(notices_in(&focus(&mut client, 3, 3, "kate", 0)), ["甲"]);
        assert!(notices_in(&focus(&mut client, 4, 3, "kate", 0)).is_empty());

        lock(&shared.notices).push("乙".into());
        assert_eq!(notices_in(&focus(&mut client, 5, 3, "kate", 0)), ["乙"]);

        let (mut other, _handle) = spawn_client(&shared);
        assert_eq!(
            notices_in(&focus(&mut other, 1, 1, "kate", 0)),
            ["甲", "乙"]
        );
    }

    #[test]
    fn a_history_that_cannot_open_leaves_a_notice() {
        let (shared, _worker) = shared();
        let (_tx, rx) = mpsc::channel();
        let h = spawn_history(&shared, || None, rx);
        h.join().unwrap();
        assert_eq!(*lock(&shared.notices), [HISTORY_OFF_NOTICE]);
    }

    #[test]
    fn the_first_run_tip_is_given_once() {
        let dir = TempDir::new();
        assert_eq!(take_first_run_tip(&dir.0).as_deref(), Some(FIRST_RUN_TIP));
        assert_eq!(take_first_run_tip(&dir.0), None);
    }

    fn type_keys(stream: &mut UnixStream, ctx: CtxId, keys: &str) -> Response {
        let mut last = Response::default();
        for (i, c) in keys.chars().enumerate() {
            last = request(
                stream,
                i as u32,
                ShellMsg::Key {
                    ctx,
                    key: KeyEvent::char(c),
                },
            );
        }
        last
    }

    fn preedit(r: &Response) -> String {
        r.actions
            .iter()
            .find_map(|a| match a {
                Action::Preedit { segments, .. } => {
                    Some(segments.iter().map(|s| s.text.as_str()).collect())
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn same_ctx_from_two_connections_stays_separate() {
        let (shared, _worker) = shared();
        let (mut a, _ha) = spawn_client(&shared);
        let (mut b, _hb) = spawn_client(&shared);
        assert_eq!(preedit(&type_keys(&mut a, 1, "su3")), "你");
        assert_eq!(preedit(&type_keys(&mut b, 1, "e03")), "感");
        assert_eq!(preedit(&type_keys(&mut a, 1, "cl3")), "你好");
        let externals: Vec<CtxId> = lock(&shared.routes).values().map(|r| r.external).collect();
        assert_eq!(externals, [1, 1]);
    }

    #[test]
    fn disconnect_drops_engine_state_of_that_connection() {
        let (shared, _worker) = shared();
        let (mut a, ha) = spawn_client(&shared);
        let (mut b, _hb) = spawn_client(&shared);
        type_keys(&mut a, 1, "su3");
        type_keys(&mut b, 1, "e03");
        let ids: Vec<CtxId> = lock(&shared.routes).keys().copied().collect();
        drop(a);
        ha.join().unwrap().ok();
        let left: Vec<String> = ids
            .iter()
            .map(|&c| lock(&shared.engine).composition(c))
            .collect();
        assert!(left.contains(&"感".to_string()));
        assert!(left.contains(&String::new()));
        assert_eq!(lock(&shared.routes).len(), 1);
    }

    #[test]
    fn stalled_client_cannot_block_writes_forever() {
        let (shared, _worker) = shared();
        let (client, server) = UnixStream::pair().unwrap();
        let probe = server.try_clone().unwrap();
        let s = Arc::clone(&shared);
        let h = thread::spawn(move || serve(&s, server));
        drop(client);
        h.join().unwrap().ok();
        assert_eq!(probe.write_timeout().unwrap(), Some(WRITE_TIMEOUT));
    }

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            TempDir(std::env::temp_dir().join(format!(
                "senti-daemon-hist-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            )))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    const HIST_KEY: [u8; 32] = [1; 32];

    fn chosen_ev(word: &str) -> HistoryEvent {
        HistoryEvent::CandidateChosen {
            program: "kate".into(),
            zhuyin: "ㄍㄢˇ".into(),
            chosen: word.into(),
        }
    }

    fn type_and_clear(shared: &Shared, ctx: CtxId, keys: &str) -> String {
        let mut e = lock(&shared.engine);
        for c in keys.chars() {
            e.handle(ShellMsg::Key {
                ctx,
                key: KeyEvent::char(c),
            });
        }
        let text = e.composition(ctx);
        e.handle(ShellMsg::Key {
            ctx,
            key: KeyEvent::named(NamedKey::Escape),
        });
        text
    }

    fn wait_for(shared: &Shared, keys: &str, want: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while type_and_clear(shared, 1, keys) != want {
            assert!(Instant::now() < deadline, "等不到 {want}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn spawn_history(
        shared: &Arc<Shared>,
        open: impl FnOnce() -> Option<Recorder> + Send + 'static,
        rx: Receiver<HistoryMsg>,
    ) -> thread::JoinHandle<()> {
        let s = Arc::clone(shared);
        let base = MemLexicon::from_tsv(SAMPLE_LEX).unwrap();
        thread::spawn(move || history_worker(&s, open, base, rx))
    }

    fn recorder_at(path: std::path::PathBuf) -> Option<Recorder> {
        let store = ime_history::FileStore::open(path, &HIST_KEY).ok()?;
        Some(Recorder::new(PrivacyPolicy::default(), Box::new(store)))
    }

    #[test]
    fn history_loads_in_the_background_and_boosts_the_engine() {
        use ime_history::HistoryStore;
        let (shared, _worker) = shared();
        let dir = TempDir::new();
        let path = dir.0.join("h.log");
        let mut store = ime_history::FileStore::open(path.clone(), &HIST_KEY).unwrap();
        for _ in 0..5 {
            store.append(&chosen_ev("敢")).unwrap();
        }
        drop(store);

        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let (tx, rx) = mpsc::channel();
        let h = spawn_history(
            &shared,
            move || {
                gate_rx.recv().ok();
                recorder_at(path)
            },
            rx,
        );
        assert_eq!(type_and_clear(&shared, 1, "e03"), "感");
        gate_tx.send(()).unwrap();
        wait_for(&shared, "e03", "敢");
        drop(tx);
        h.join().unwrap();
    }

    #[test]
    fn committed_word_pairs_become_bigrams() {
        let dir = TempDir::new();
        let mut rec = recorder_at(dir.0.join("h.log")).unwrap();
        let ev = HistoryEvent::Committed {
            program: "kate".into(),
            words: vec!["你好".into(), "世界".into()],
        };
        rec.record(&ev, true).unwrap();
        let base = MemLexicon::from_tsv(SAMPLE_LEX).unwrap();
        let lex = boosted(&base, &mut rec);
        assert!(lex.bigram("你好", "世界") > 0.0);
        assert_eq!(lex.bigram("世界", "你好"), 0.0);
    }

    #[test]
    fn learned_words_are_usable_right_after_learning() {
        let (shared, _worker) = shared();
        let dir = TempDir::new();
        let path = dir.0.join("h.log");
        let (tx, rx) = mpsc::channel();
        let h = spawn_history(&shared, move || recorder_at(path), rx);
        wait_for(&shared, "su3cl3", "你好");
        tx.send(HistoryMsg::Effect(Effect::WordLearned {
            ctx: 1,
            program: "kate".into(),
            zhuyin: "ㄋㄧˇ ㄏㄠˇ".into(),
            text: "妳好".into(),
            record: true,
        }))
        .unwrap();
        wait_for(&shared, "su3cl3", "妳好");
        drop(tx);
        h.join().unwrap();
    }

    #[test]
    fn lexicon_refreshes_after_enough_recorded_events() {
        let (shared, _worker) = shared();
        let dir = TempDir::new();
        let path = dir.0.join("h.log");
        let (tx, rx) = mpsc::channel();
        let h = spawn_history(&shared, move || recorder_at(path), rx);
        wait_for(&shared, "e03", "感");
        for _ in 0..REFRESH_EVERY {
            tx.send(HistoryMsg::Effect(Effect::CandidateChosen {
                ctx: 1,
                program: "kate".into(),
                zhuyin: "ㄍㄢˇ".into(),
                chosen: "敢".into(),
                record: true,
            }))
            .unwrap();
        }
        wait_for(&shared, "e03", "敢");
        drop(tx);
        h.join().unwrap();
    }

    #[test]
    fn unrecorded_effects_never_reach_the_boost() {
        let (shared, _worker) = shared();
        let dir = TempDir::new();
        let path = dir.0.join("h.log");
        let (tx, rx) = mpsc::channel();
        let h = spawn_history(&shared, move || recorder_at(path), rx);
        for _ in 0..REFRESH_EVERY * 2 {
            tx.send(HistoryMsg::Effect(Effect::CandidateChosen {
                ctx: 1,
                program: "kate".into(),
                zhuyin: "ㄍㄢˇ".into(),
                chosen: "敢".into(),
                record: false,
            }))
            .unwrap();
        }
        drop(tx);
        h.join().unwrap();
        assert_eq!(type_and_clear(&shared, 1, "e03"), "感");
    }

    fn ask(tx: &Sender<HistoryMsg>, req: AdminReq) -> AdminReply {
        let (rtx, rrx) = mpsc::channel();
        tx.send(HistoryMsg::Admin(req, rtx)).unwrap();
        rrx.recv_timeout(Duration::from_secs(5)).unwrap()
    }

    fn add(tx: &Sender<HistoryMsg>, zhuyin: &str, text: &str) -> AdminReply {
        ask(
            tx,
            AdminReq::AddWord {
                zhuyin: zhuyin.into(),
                text: text.into(),
            },
        )
    }

    fn listed(tx: &Sender<HistoryMsg>) -> Vec<WordInfo> {
        match ask(tx, AdminReq::ListWords) {
            AdminReply::Words { words, .. } => words,
            other => panic!("預期詞表，收到 {other:?}"),
        }
    }

    #[test]
    fn added_words_work_immediately_and_can_be_forgotten() {
        let (shared, _worker) = shared();
        let dir = TempDir::new();
        let path = dir.0.join("h.log");
        let (tx, rx) = mpsc::channel();
        let h = spawn_history(&shared, move || recorder_at(path), rx);
        wait_for(&shared, "su3cl3", "你好");

        assert_eq!(add(&tx, "ㄋㄧˇ ㄏㄠˇ", "妳好"), AdminReply::Done);
        assert_eq!(type_and_clear(&shared, 1, "su3cl3"), "妳好");
        let words = listed(&tx);
        assert_eq!(words.len(), 1);
        assert!(words[0].manual && words[0].text == "妳好");

        assert_eq!(
            ask(
                &tx,
                AdminReq::ForgetWord {
                    text: "妳好".into()
                }
            ),
            AdminReply::Done
        );
        assert_eq!(type_and_clear(&shared, 1, "su3cl3"), "你好");
        assert!(listed(&tx).is_empty());
        drop(tx);
        h.join().unwrap();
    }

    #[test]
    fn adding_without_zhuyin_uses_the_lexicon_readings() {
        let (shared, _worker) = shared();
        let dir = TempDir::new();
        let path = dir.0.join("h.log");
        let (tx, rx) = mpsc::channel();
        let h = spawn_history(&shared, move || recorder_at(path), rx);
        assert_eq!(add(&tx, "", "妳好"), AdminReply::Done);
        let words = listed(&tx);
        assert_eq!(words[0].zhuyin, "ㄋㄧˇ ㄏㄠˇ");
        drop(tx);
        h.join().unwrap();
    }

    #[test]
    fn invalid_words_are_rejected_with_a_reason() {
        let (shared, _worker) = shared();
        let dir = TempDir::new();
        let path = dir.0.join("h.log");
        let (tx, rx) = mpsc::channel();
        let h = spawn_history(&shared, move || recorder_at(path), rx);
        for (zhuyin, text) in [
            ("ㄋㄧˇ", "妳好"),
            ("ㄋㄧˇ ㄏㄠˇ ㄏㄠˇ", "妳好"),
            ("abc def", "妳好"),
            ("ㄋㄧˇ ㄏㄠˇ", ""),
            ("ㄋㄧˇ ㄏㄠˇ", "hi"),
            ("ㄋㄧˇ ㄏㄠˇ", "妳 好"),
            ("ㄋㄧˇ ㄏㄠˇ", "一二三四五六七"),
            ("", "妳?"),
        ] {
            assert!(
                matches!(add(&tx, zhuyin, text), AdminReply::Error(_)),
                "{zhuyin:?} {text:?}"
            );
        }
        assert!(listed(&tx).is_empty());
        drop(tx);
        h.join().unwrap();
    }

    #[test]
    fn toneless_first_tone_zhuyin_is_normalized() {
        let base = MemLexicon::from_tsv(SAMPLE_LEX).unwrap();
        let (zhuyin, text) = normalize_word(&base, " ㄋㄧˇ   ㄏㄠˇ ", " 妳好 ").unwrap();
        assert_eq!((zhuyin.as_str(), text.as_str()), ("ㄋㄧˇ ㄏㄠˇ", "妳好"));
        let (zhuyin, _) = normalize_word(&base, "ㄅㄚ", "爸").unwrap();
        assert_eq!(zhuyin, "ㄅㄚ");
    }

    #[test]
    fn forgetting_all_learned_words_and_clearing_history() {
        let (shared, _worker) = shared();
        let dir = TempDir::new();
        let path = dir.0.join("h.log");
        let (tx, rx) = mpsc::channel();
        let h = spawn_history(&shared, move || recorder_at(path), rx);
        add(&tx, "ㄋㄧˇ ㄏㄠˇ", "妳好");
        tx.send(HistoryMsg::Effect(Effect::CandidateChosen {
            ctx: 1,
            program: "kate".into(),
            zhuyin: "ㄍㄢˇ".into(),
            chosen: "敢".into(),
            record: true,
        }))
        .unwrap();
        assert_eq!(ask(&tx, AdminReq::ForgetLearned), AdminReply::Done);
        assert!(listed(&tx).is_empty());
        assert_eq!(ask(&tx, AdminReq::ClearHistory), AdminReply::Done);
        assert_eq!(type_and_clear(&shared, 1, "su3cl3"), "你好");
        drop(tx);
        h.join().unwrap();
    }

    #[test]
    fn admin_requests_fail_cleanly_without_history() {
        let (shared, _worker) = shared();
        assert!(matches!(
            ask_history(&shared, AdminReq::ListWords),
            AdminReply::Error(_)
        ));
        let (client, handle) = spawn_client(&shared);
        let mut client = client;
        write_frame(
            &mut client,
            &Frame::Admin {
                id: 9,
                req: AdminReq::ClearHistory,
            },
        )
        .unwrap();
        match read_frame(&mut client).unwrap() {
            Frame::AdminReply {
                id: 9,
                reply: AdminReply::Error(_),
            } => {}
            other => panic!("預期錯誤回應，收到 {other:?}"),
        }
        let r = type_keys(&mut client, 3, "su3cl3");
        assert_eq!(preedit(&r), "你好");
        drop(client);
        handle.join().unwrap().unwrap_err();
    }

    #[test]
    fn settings_are_reapplied_when_the_config_file_changes() {
        let dir = TempDir::new();
        std::fs::create_dir_all(&dir.0).unwrap();
        let path = dir.0.join("config");
        let lexicon = MemLexicon::from_tsv(SAMPLE_LEX).unwrap();
        let (watch, settings, _) = ConfigWatch::new(path.clone(), lexicon.clone());
        assert!(!settings.typo_fixing);
        let (worker_shared, _worker) = shared();
        let shared = Shared {
            engine: Mutex::new(Engine::new(
                Box::new(Dachen),
                Arc::new(watch.tuned(&lexicon)),
                english(),
                EngineConfig::default(),
            )),
            routes: Mutex::new(HashMap::new()),
            next_ctx: AtomicU64::new(1),
            predictor: worker_shared.predictor.clone(),
            history: None,
            notices: Mutex::new(Vec::new()),
            config: Some(watch),
        };
        lock(&shared.engine).handle(ShellMsg::FocusIn {
            ctx: 1,
            program: "kate".into(),
            caps: 0,
        });
        assert_eq!(type_and_clear(&shared, 1, "s3"), "s3");

        let write = |text: &str, secs: u64| {
            std::fs::write(&path, text).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
                .unwrap();
        };
        write("typo_fixing = on\n", 1);
        reload_settings(&shared);
        assert_eq!(type_and_clear(&shared, 1, "s3"), "你");

        write("typo_fixing = off\nwrong_tones = off\n", 2);
        reload_settings(&shared);
        assert_eq!(type_and_clear(&shared, 1, "s3"), "s3");
        assert!(!lock(&shared.config.as_ref().unwrap().state).0.wrong_tones);

        let weights = dir.0.join(WEIGHTS_FILE);
        std::fs::write(&weights, "擬 100\n").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&weights)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(3))
            .unwrap();
        let before = lock(&shared.engine).composition(1);
        reload_settings(&shared);
        let mut e = lock(&shared.engine);
        for c in "su3".chars() {
            e.handle(ShellMsg::Key {
                ctx: 1,
                key: KeyEvent::char(c),
            });
        }
        let top = e.composition(1);
        drop(e);
        assert_eq!(before, "");
        assert_eq!(top, "擬");
    }

    #[test]
    fn admin_requests_reach_the_worker_over_a_connection() {
        let (shared, _worker) = shared();
        let dir = TempDir::new();
        let path = dir.0.join("h.log");
        let (tx, rx) = mpsc::channel();
        let h = spawn_history(&shared, move || recorder_at(path), rx);
        let shared = Arc::new(Shared {
            engine: Mutex::new(Engine::new(
                Box::new(Dachen),
                Arc::new(MemLexicon::from_tsv(SAMPLE_LEX).unwrap()),
                english(),
                EngineConfig::default(),
            )),
            routes: Mutex::new(HashMap::new()),
            next_ctx: AtomicU64::new(1),
            predictor: shared.predictor.clone(),
            history: Some(tx.clone()),
            notices: Mutex::new(Vec::new()),
            config: None,
        });
        let (mut client, handle) = spawn_client(&shared);
        write_frame(
            &mut client,
            &Frame::Admin {
                id: 4,
                req: AdminReq::AddWord {
                    zhuyin: String::new(),
                    text: "妳好".into(),
                },
            },
        )
        .unwrap();
        assert_eq!(
            read_frame(&mut client).unwrap(),
            Frame::AdminReply {
                id: 4,
                reply: AdminReply::Done
            }
        );
        drop(client);
        handle.join().unwrap().unwrap_err();
        drop(tx);
        drop(shared);
        h.join().unwrap();
    }

    #[test]
    fn worker_exits_quietly_when_history_cannot_open() {
        let (shared, _worker) = shared();
        let (tx, rx) = mpsc::channel();
        let h = spawn_history(&shared, || None, rx);
        drop(tx);
        h.join().unwrap();
    }

    #[test]
    fn connection_guard_releases_its_slot() {
        let n = Arc::new(AtomicUsize::new(1));
        drop(ConnGuard(Arc::clone(&n)));
        assert_eq!(n.load(Ordering::SeqCst), 0);
    }
}
