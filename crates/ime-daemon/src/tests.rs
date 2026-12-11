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
        model: None,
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
fn a_chosen_candidate_applies_once_the_sentence_is_committed() {
    let (shared, _worker) = shared();
    let dir = TempDir::new();
    let path = dir.0.join("h.log");
    let (tx, rx) = mpsc::channel();
    let h = spawn_history(&shared, move || recorder_at(path), rx);
    wait_for(&shared, "e03", "感");
    tx.send(HistoryMsg::Effect(Effect::CandidateChosen {
        ctx: 1,
        program: "kate".into(),
        zhuyin: "ㄍㄢˇ".into(),
        chosen: "敢".into(),
        record: true,
    }))
    .unwrap();
    tx.send(HistoryMsg::Effect(Effect::Committed {
        ctx: 1,
        program: "kate".into(),
        text: "敢".into(),
        words: vec!["敢".into()],
        record: true,
    }))
    .unwrap();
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
        model: None,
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
        model: None,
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
