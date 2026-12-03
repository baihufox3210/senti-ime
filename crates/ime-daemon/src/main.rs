use ime_core::decoder::{Decoder, split_words};
use ime_core::llm::LlmResult;
use ime_core::segment::segment;
use ime_core::{Dachen, Effect, Engine, EngineConfig, EnglishLexicon, MemLexicon, raw_from_str};
use ime_history::{FileStore, HistoryEvent, PrivacyPolicy, Recorder};
use ime_platform::{FileKeyStore, KeyStore, SystemKeyStore, harden_process, paths, transport};
use ime_predictor::{
    LanguageModel, NullModel, Predictor, PredictorConfig, PredictorHandle, PredictorWorker,
};
use ime_protocol::{CtxId, Frame, ShellMsg, read_frame, write_frame};
use std::collections::HashMap;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

const SAMPLE_LEX: &str = include_str!("../../../data/lexicon.sample.tsv");
const SAMPLE_EN: &str = include_str!("../../../data/english.sample.txt");

const BOOST_SCALE: f32 = 0.5;
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const REFRESH_EVERY: u32 = 20;
const HISTORY_FILE: &str = "history.log";
const HISTORY_KEY: &str = "history";
#[cfg(feature = "llama")]
const MODEL_FILE: &str = "models/model.gguf";

const USAGE: &str = "\
用法：senti-ime-daemon [選項]

  --lexicon FILE      中文詞庫（預設在資料目錄找 lexicon.tsv，找不到用內建範例）
  --english FILE      英文字表（預設在資料目錄找 english.txt，找不到用內建範例）
  --model FILE        GGUF 語言模型（需 llama 功能；也可用 IME_LLAMA_MODEL，
                      預設在資料目錄找 models/model.gguf）
  --llm-threads N     語言模型使用的執行緒數
  --endpoint PATH     IPC 位址
  --no-llm            停用語言模型
  --no-history        停用輸入紀錄
  --dev-keys          紀錄金鑰改存在設定目錄的檔案（僅供開發，不使用系統金鑰庫）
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

#[derive(Debug, Default, PartialEq)]
struct Args {
    lexicon: Option<PathBuf>,
    english: Option<PathBuf>,
    model: Option<PathBuf>,
    llm_threads: Option<i32>,
    endpoint: Option<String>,
    no_llm: bool,
    no_history: bool,
    dev_keys: bool,
    no_harden: bool,
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Args>, String> {
    let mut a = Args::default();
    let mut it = args.into_iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{flag} 需要參數"));
        match flag.as_str() {
            "--lexicon" => a.lexicon = Some(value()?.into()),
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
            "--no-llm" => a.no_llm = true,
            "--no-history" => a.no_history = true,
            "--dev-keys" => a.dev_keys = true,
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

fn load_text(explicit: Option<&Path>, name: &str, fallback: &str) -> io::Result<String> {
    let Some(path) = explicit
        .map(Path::to_path_buf)
        .or_else(|| paths::find_data(name))
    else {
        log!("找不到 {name}，使用內建範例資料");
        return Ok(fallback.to_string());
    };
    std::fs::read_to_string(&path)
        .map_err(|e| io::Error::new(e.kind(), format!("讀取 {} 失敗：{e}", path.display())))
}

struct Lexicons {
    base: MemLexicon,
    english: Arc<EnglishLexicon>,
    cfg: EngineConfig,
}

impl Lexicons {
    fn split(&self, raw: &str, text: &str) -> Vec<String> {
        let spans = segment(&raw_from_str(raw), &Dachen, &self.english, &self.cfg.costs);
        let segs = Decoder::new(self.cfg.decode.clone()).decode(&spans, &self.base, &[]);
        split_words(&segs, text).unwrap_or_default()
    }

    fn boosted(&self, recorder: Option<&Recorder>) -> MemLexicon {
        let boost = recorder.and_then(|rec| {
            rec.lexicon_boost(BOOST_SCALE, |raw, text| self.split(raw, text))
                .inspect_err(|e| log!("讀取個人詞頻失敗，暫不套用：{e}"))
                .ok()
        });
        self.base.with_boost(boost.unwrap_or_default())
    }
}

fn open_history(args: &Args) -> Option<Recorder> {
    if args.no_history {
        log!("已停用輸入紀錄");
        return None;
    }
    let key = if args.dev_keys {
        FileKeyStore::new(paths::config_dir().join("keys")).get_or_create(HISTORY_KEY)
    } else {
        SystemKeyStore::new().get_or_create(HISTORY_KEY)
    };
    let key = match key {
        Ok(k) => k,
        Err(e) => {
            log!("無法取得紀錄金鑰，本次停用輸入紀錄：{e}");
            return None;
        }
    };
    let path = paths::data_dir().join(HISTORY_FILE);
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
                match LlamaModel::load(&cfg) {
                    Ok(m) => return Box::new(m),
                    Err(e) => log!("載入模型 {} 失敗，停用語言模型：{e}", p.display()),
                }
            }
            None => log!("找不到語言模型檔，停用語言模型"),
        }
    }
    #[cfg(not(feature = "llama"))]
    if args.model.is_some() || args.llm_threads.is_some() {
        log!("此版本未啟用 llama 功能，忽略 --model / --llm-threads");
    }
    Box::new(NullModel)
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
    history: Option<Sender<Effect>>,
}

fn to_event(eff: Effect) -> Option<(HistoryEvent, bool)> {
    Some(match eff {
        Effect::Llm(_) => return None,
        Effect::Committed {
            program,
            raw,
            text,
            record,
            ..
        } => (HistoryEvent::Committed { program, raw, text }, record),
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
            raw,
            to_english,
            record,
            ..
        } => (
            HistoryEvent::LangToggled {
                program,
                raw,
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
    })
}

fn dispatch(shared: &Shared, effects: Vec<Effect>) {
    for eff in effects {
        match eff {
            Effect::Llm(job) => shared.predictor.submit(job),
            other => {
                if let Some(tx) = &shared.history {
                    tx.send(other).ok();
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
    let result = (|| -> io::Result<()> {
        loop {
            let Frame::Request { id, mut msg } = read_frame(&mut reader)? else {
                continue;
            };
            let external = msg.ctx();
            let ctx = *ids
                .entry(external)
                .or_insert_with(|| shared.next_ctx.fetch_add(1, Ordering::Relaxed));
            *msg.ctx_mut() = ctx;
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
            let (resp, effects) = {
                let mut engine = lock(&shared.engine);
                let resp = engine.handle(msg);
                (resp, engine.take_effects())
            };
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
    let Some(actions) = lock(&shared.engine).apply_llm(res) else {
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

fn history_worker(shared: &Shared, mut rec: Recorder, lexicons: Lexicons, rx: Receiver<Effect>) {
    let mut since_refresh = 0;
    for eff in rx {
        let Some((ev, record)) = to_event(eff) else {
            continue;
        };
        match rec.record(&ev, record) {
            Ok(true) => {
                since_refresh += 1;
                if since_refresh >= REFRESH_EVERY {
                    since_refresh = 0;
                    let lex = lexicons.boosted(Some(&rec));
                    lock(&shared.engine).set_lexicon(Arc::new(lex));
                }
            }
            Ok(false) => {}
            Err(e) => log!("寫入輸入紀錄失敗：{e}"),
        }
    }
}

fn run(args: Args) -> io::Result<()> {
    if args.no_harden || cfg!(debug_assertions) {
        log!("未啟用行程保護（core dump / ptrace）");
    } else if let Err(e) = harden_process() {
        log!("啟用行程保護失敗：{e}");
    }

    let english = EnglishLexicon::from_list(&load_text(
        args.english.as_deref(),
        "english.txt",
        SAMPLE_EN,
    )?)
    .map_err(|e| invalid("英文字表", e))?;
    let english = Arc::new(english);
    let base = MemLexicon::from_tsv(&load_text(
        args.lexicon.as_deref(),
        "lexicon.tsv",
        SAMPLE_LEX,
    )?)
    .map_err(|e| invalid("中文詞庫", e))?;

    let model = load_model(&args);
    let cfg = EngineConfig {
        enable_llm: model.name() != NullModel.name(),
        ..EngineConfig::default()
    };
    let lexicons = Lexicons {
        base,
        english: Arc::clone(&english),
        cfg: cfg.clone(),
    };
    let recorder = open_history(&args);
    let lex = lexicons.boosted(recorder.as_ref());
    log!("詞庫 {} 筆，語言模型：{}", lex.len(), model.name());

    let engine = Engine::new(Box::new(Dachen), Arc::new(lex), english, cfg);
    let worker = PredictorWorker::spawn(Predictor::new(model, PredictorConfig::default()));
    let (history_tx, history_rx) = match recorder {
        Some(_) => {
            let (tx, rx) = mpsc::channel();
            (Some(tx), Some(rx))
        }
        None => (None, None),
    };
    let shared = Arc::new(Shared {
        engine: Mutex::new(engine),
        routes: Mutex::new(HashMap::new()),
        next_ctx: AtomicU64::new(1),
        predictor: worker.handle(),
        history: history_tx,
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
    if let (Some(rec), Some(rx)) = (recorder, history_rx) {
        let shared = Arc::clone(&shared);
        thread::Builder::new()
            .name("history".into())
            .spawn(move || history_worker(&shared, rec, lexicons, rx))?;
    }

    let endpoint = args.endpoint.unwrap_or_else(paths::ipc_endpoint);
    let listener = bind(&endpoint)?;
    log!("監聽 {endpoint}");
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                let shared = Arc::clone(&shared);
                thread::Builder::new().name("conn".into()).spawn(move || {
                    if let Err(e) = serve(&shared, stream)
                        && e.kind() != io::ErrorKind::UnexpectedEof
                    {
                        log!("連線結束：{e}");
                    }
                })?;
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
    use ime_core::llm::LlmJob;
    use ime_protocol::{Action, KeyEvent, NamedKey, Response};
    use std::os::unix::net::UnixStream;

    fn args(v: &[&str]) -> Result<Option<Args>, String> {
        parse_args(v.iter().map(|s| s.to_string()))
    }

    fn lexicons() -> Lexicons {
        Lexicons {
            base: MemLexicon::from_tsv(SAMPLE_LEX).unwrap(),
            english: Arc::new(EnglishLexicon::from_list(SAMPLE_EN).unwrap()),
            cfg: EngineConfig::default(),
        }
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
            "--no-history",
            "--dev-keys",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(a.lexicon, Some("a.tsv".into()));
        assert_eq!(a.model, Some("m.gguf".into()));
        assert_eq!(a.llm_threads, Some(4));
        assert!(a.no_history && a.dev_keys && !a.no_llm);
        assert_eq!(args(&["--help"]), Ok(None));
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(args(&["--endpoint"]).unwrap_err().contains("需要參數"));
        assert!(args(&["--llm-threads", "0"]).is_err());
        assert!(args(&["--llm-threads", "x"]).is_err());
        assert!(args(&["--bogus"]).unwrap_err().contains("未知參數"));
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
            want_prediction: false,
        };
        assert!(to_event(Effect::Llm(job)).is_none());
    }

    #[test]
    fn splits_committed_text_with_the_base_lexicon() {
        let l = lexicons();
        assert_eq!(l.split("gj bj4z83", "輸入法"), ["輸入法"]);
        assert_eq!(l.split("su3cl3", "妳好"), ["妳好"]);
        assert!(l.split("su3cl3", "完全不同的字").is_empty());
    }

    #[test]
    fn boost_is_skipped_without_history() {
        let lex = lexicons().boosted(None);
        assert!(!lex.is_empty());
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
        let l = lexicons();
        let engine = Engine::new(
            Box::new(Dachen),
            Arc::new(MemLexicon::from_tsv(SAMPLE_LEX).unwrap()),
            l.english,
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
}
