use ime_core::decoder::{Decoder, decode, split_words};
use ime_core::engine::{Effect, Engine, EngineConfig};
use ime_core::keymap::Dachen;
use ime_core::lexicon::{EnglishLexicon, MemLexicon};
use ime_core::llm::{LlmJob, LlmResult};
use ime_core::raw_from_str;
use ime_core::segment::{Costs, segment};
use ime_protocol::{Action, CtxId, KeyEvent, NamedKey, Response, ShellMsg, caps};
use std::sync::Arc;

const LEX: &str = include_str!("../../../data/lexicon.sample.tsv");
const EN: &str = include_str!("../../../data/english.sample.txt");
const CTX: CtxId = 1;

fn convert(keys: &str) -> String {
    let lex = MemLexicon::from_tsv(LEX).unwrap();
    let en = EnglishLexicon::from_list(EN).unwrap();
    let spans = segment(&raw_from_str(keys), &Dachen, &en, &Costs::default());
    decode(&spans, &lex)
        .iter()
        .map(|s| s.text.as_str())
        .collect()
}

fn engine(llm: bool) -> Engine {
    let mut e = Engine::new(
        Box::new(Dachen),
        Arc::new(MemLexicon::from_tsv(LEX).unwrap()),
        Arc::new(EnglishLexicon::from_list(EN).unwrap()),
        EngineConfig {
            enable_llm: llm,
            ..EngineConfig::default()
        },
    );
    e.handle(ShellMsg::FocusIn {
        ctx: CTX,
        program: "kate".into(),
        caps: 0,
    });
    e
}

fn press(e: &mut Engine, key: KeyEvent) -> Response {
    e.handle(ShellMsg::Key { ctx: CTX, key })
}

fn named(e: &mut Engine, k: NamedKey) -> Response {
    press(e, KeyEvent::named(k))
}

fn type_str(e: &mut Engine, s: &str) {
    for c in s.chars() {
        press(e, KeyEvent::char(c));
    }
}

fn committed(r: &Response) -> Option<String> {
    r.actions.iter().find_map(|a| match a {
        Action::Commit(t) => Some(t.clone()),
        _ => None,
    })
}

fn preedit_text(r: &Response) -> Option<String> {
    r.actions.iter().find_map(|a| match a {
        Action::Preedit { segments, .. } => {
            Some(segments.iter().map(|s| s.text.as_str()).collect())
        }
        _ => None,
    })
}

fn candidates(r: &Response) -> Vec<String> {
    r.actions
        .iter()
        .find_map(|a| match a {
            Action::Candidates { items, .. } => Some(items.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

fn last_job(e: &mut Engine) -> LlmJob {
    e.take_effects()
        .into_iter()
        .rev()
        .find_map(|f| match f {
            Effect::Llm(j) => Some(j),
            _ => None,
        })
        .expect("沒有 LLM 工作")
}

#[test]
fn mixed_input() {
    let cases = [
        ("e03", "感"),
        ("su3cl3", "你好"),
        ("the", "the"),
        ("hello world", "hello world"),
        ("gj bj4z83", "輸入法"),
        ("rup wu0 ", "今天"),
        ("5j/ jp6", "中文"),
        ("m/4docker hk4g4", "用docker 測試"),
        ("2026", "2026"),
    ];
    for (keys, want) in cases {
        assert_eq!(convert(keys), want, "keys = {keys:?}");
    }
}

#[test]
fn engine_commit_and_effects() {
    let mut e = engine(false);
    type_str(&mut e, "su3cl3");
    assert_eq!(e.composition(CTX), "你好");
    let r = named(&mut e, NamedKey::Enter);
    assert_eq!(committed(&r).as_deref(), Some("你好"));
    assert!(
        e.take_effects()
            .iter()
            .any(|f| matches!(f, Effect::Committed { text, .. } if text == "你好"))
    );
}

#[test]
fn shows_letters_until_convertible() {
    let mut e = engine(false);
    let shown: Vec<String> = "su3cl3"
        .chars()
        .map(|c| preedit_text(&press(&mut e, KeyEvent::char(c))).unwrap())
        .collect();
    assert_eq!(shown, ["s", "su", "你", "你c", "你cl", "你好"]);

    let mut e = engine(false);
    type_str(&mut e, "dock");
    assert_eq!(e.composition(CTX), "dock");

    let mut e = engine(false);
    type_str(&mut e, "su3cl");
    let r = named(&mut e, NamedKey::Enter);
    assert_eq!(committed(&r).as_deref(), Some("你cl"));
}

#[test]
fn candidate_selection_locks() {
    let mut e = engine(false);
    type_str(&mut e, "e03");
    named(&mut e, NamedKey::Down);
    press(&mut e, KeyEvent::char('2'));
    assert_eq!(e.composition(CTX), "敢");
}

#[test]
fn candidate_window_lists_words_ending_at_cursor() {
    let mut e = engine(false);
    type_str(&mut e, "gj bj4z83");
    assert_eq!(e.composition(CTX), "輸入法");
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidates(&r), ["輸入法", "法"]);
}

#[test]
fn editing_one_char_keeps_the_word() {
    let mut e = engine(false);
    type_str(&mut e, "su3cl3");
    named(&mut e, NamedKey::Left);
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidates(&r), ["你", "妳", "擬"]);
    press(&mut e, KeyEvent::char('2'));
    assert_eq!(e.composition(CTX), "妳好");

    type_str(&mut e, "e03");
    assert_eq!(e.composition(CTX), "妳感好");
    let r = named(&mut e, NamedKey::Enter);
    assert_eq!(committed(&r).as_deref(), Some("妳感好"));
}

#[test]
fn cursor_editing_in_the_middle() {
    let mut e = engine(false);
    type_str(&mut e, "rup ");
    named(&mut e, NamedKey::Home);
    type_str(&mut e, "su3");
    assert_eq!(e.composition(CTX), "你今");
    named(&mut e, NamedKey::Delete);
    assert_eq!(e.composition(CTX), "你up ");
    named(&mut e, NamedKey::End);
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "你up");
}

#[test]
fn tab_toggles_language() {
    let mut e = engine(false);
    type_str(&mut e, "e03");
    named(&mut e, NamedKey::Tab);
    assert_eq!(e.composition(CTX), "e03");
    named(&mut e, NamedKey::Tab);
    assert_eq!(e.composition(CTX), "感");
}

#[test]
fn password_field_passthrough() {
    let mut e = engine(true);
    e.take_effects();
    e.handle(ShellMsg::FocusIn {
        ctx: 9,
        program: "x".into(),
        caps: caps::PASSWORD,
    });
    let r = e.handle(ShellMsg::Key {
        ctx: 9,
        key: KeyEvent::char('e'),
    });
    assert!(!r.handled);
    assert!(e.take_effects().is_empty());
}

#[test]
fn sensitive_field_does_not_send_llm_jobs() {
    let mut e = engine(true);
    e.handle(ShellMsg::FocusIn {
        ctx: CTX,
        program: "bank".into(),
        caps: caps::SENSITIVE,
    });
    type_str(&mut e, "e03");
    assert_eq!(e.composition(CTX), "感");
    assert!(!e.take_effects().iter().any(|f| matches!(f, Effect::Llm(_))));
}

#[test]
fn llm_correction_and_revert() {
    let mut e = engine(true);
    type_str(&mut e, "e03");
    let job = last_job(&mut e);
    assert_eq!(job.candidates[0], "感");
    assert_eq!(job.candidates[1], "敢");

    let acts = e.apply_llm(LlmResult {
        best: Some(1),
        ..LlmResult::empty(&job)
    });
    assert!(acts.is_some());
    assert_eq!(e.composition(CTX), "敢");

    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "感");

    assert!(
        e.apply_llm(LlmResult {
            best: Some(1),
            ..LlmResult::empty(&job)
        })
        .is_none()
    );
}

#[test]
fn llm_candidates_include_multi_word_edits() {
    let mut e = engine(true);
    type_str(&mut e, "e03 ");
    type_str(&mut e, "su3");
    let job = last_job(&mut e);
    let sentences = &job.candidates;
    assert_eq!(sentences[0], e.composition(CTX));
    assert!(
        sentences.iter().skip(1).any(|s| {
            let a: Vec<char> = s.chars().collect();
            let b: Vec<char> = sentences[0].chars().collect();
            a.len() == b.len() && a.iter().zip(&b).filter(|(x, y)| x != y).count() >= 2
        }),
        "應有同時改兩個字的候選：{sentences:?}"
    );
}

#[test]
fn ghost_text_is_accepted_with_right_arrow() {
    let mut e = engine(true);
    type_str(&mut e, "su3cl3");
    let job = last_job(&mut e);
    assert!(job.want_prediction);
    let acts = e
        .apply_llm(LlmResult {
            ghost: Some("，世界".into()),
            ..LlmResult::empty(&job)
        })
        .unwrap();
    assert_eq!(
        preedit_text(&Response {
            handled: true,
            actions: acts
        })
        .as_deref(),
        Some("你好，世界")
    );
    let r = named(&mut e, NamedKey::Right);
    assert_eq!(committed(&r).as_deref(), Some("你好，世界"));
}

#[test]
fn committed_text_splits_into_words_for_history() {
    let mut e = engine(false);
    type_str(&mut e, "su3cl3");
    named(&mut e, NamedKey::Left);
    named(&mut e, NamedKey::Down);
    press(&mut e, KeyEvent::char('2'));
    e.take_effects();
    named(&mut e, NamedKey::Enter);
    let (raw, text) = e
        .take_effects()
        .into_iter()
        .find_map(|f| match f {
            Effect::Committed { raw, text, .. } => Some((raw, text)),
            _ => None,
        })
        .unwrap();
    assert_eq!(text, "妳好");

    let cfg = EngineConfig::default();
    let lex = MemLexicon::from_tsv(LEX).unwrap();
    let en = EnglishLexicon::from_list(EN).unwrap();
    let spans = segment(&raw_from_str(&raw), &Dachen, &en, &cfg.costs);
    let segs = Decoder::new(cfg.decode).decode(&spans, &lex, &[]);
    assert_eq!(split_words(&segs, &text), Some(vec!["妳好".to_string()]));
}
