use super::*;
use crate::keymap::Dachen;
use crate::lexicon::MemLexicon;

const CTX: CtxId = 1;
const LEX: &str = "你\tㄋㄧˇ\t10\n妳\tㄋㄧˇ\t5\n好\tㄏㄠˇ\t10\n你好\tㄋㄧˇ ㄏㄠˇ\t50\n";
const LEX_SPLIT: &str = "你\tㄋㄧˇ\t10\n妳\tㄋㄧˇ\t5\n好\tㄏㄠˇ\t10\n郝\tㄏㄠˇ\t1\n";

fn lex(src: &str) -> Arc<dyn Lexicon> {
    Arc::new(MemLexicon::from_tsv(src).unwrap())
}

fn engine_with(src: &str, cfg: EngineConfig) -> Engine {
    let mut e = Engine::new(
        Box::new(Dachen),
        lex(src),
        Arc::new(EnglishLexicon::default()),
        cfg,
    );
    focus(&mut e, 0);
    e
}

fn engine() -> Engine {
    engine_with(
        LEX,
        EngineConfig {
            word_completion: None,
            ..EngineConfig::default()
        },
    )
}

const LEX_COMPLETE: &str = "謝\tㄒㄧㄝˋ\t100\n謝謝\tㄒㄧㄝˋ ㄒㄧㄝˋ\t300\n謝意\tㄒㄧㄝˋ ㄧˋ\t10\n";

#[test]
fn half_typed_word_is_offered_to_the_model_to_confirm_as_a_ghost() {
    let mut e = engine_with(LEX_COMPLETE, EngineConfig::default());
    type_str(&mut e, "vu,4");
    assert_eq!(e.ghost(CTX), None);
    let job = last_job(&mut e);
    assert!(job.want_prediction);
    let hint = job.completion.clone().expect("補全提示");
    assert_eq!(hint.rest, "謝");
    assert!(hint.conf > 0.5);

    let res = LlmResult {
        ghost: Some(hint.rest),
        ..LlmResult::empty(&job)
    };
    assert!(e.apply_llm(res).is_some());
    let r = named(&mut e, NamedKey::Right);
    assert!(r.actions.contains(&Action::Commit("謝謝".into())));
}

#[test]
fn unlikely_completions_and_a_disabled_setting_leave_no_hint() {
    let mut e = engine_with(LEX_COMPLETE, EngineConfig::default());
    type_str(&mut e, "vu,4vu,4");
    assert_eq!(e.ghost(CTX), None);
    let job = last_job(&mut e);
    assert!(job.want_prediction);
    assert_eq!(job.completion, None);

    let off = EngineConfig {
        word_completion: None,
        ..EngineConfig::default()
    };
    let mut e = engine_with(LEX_COMPLETE, off);
    type_str(&mut e, "vu,4");
    let job = last_job(&mut e);
    assert!(job.want_prediction);
    assert_eq!(job.completion, None);
}

#[test]
fn completion_follows_a_correction_by_the_model() {
    let lex =
        "謝\tㄒㄧㄝˋ\t100\n瀉\tㄒㄧㄝˋ\t60\n謝謝\tㄒㄧㄝˋ ㄒㄧㄝˋ\t300\n瀉瀉\tㄒㄧㄝˋ ㄒㄧㄝˋ\t1\n";
    let mut e = engine_with(lex, EngineConfig::default());
    type_str(&mut e, "vu,4");
    let job = last_job(&mut e);
    let alt = job
        .candidates
        .iter()
        .position(|c| c == "瀉")
        .expect("瀉 在候選裡");
    let res = LlmResult {
        best: Some(alt),
        ..LlmResult::empty(&job)
    };
    e.apply_llm(res);
    assert_eq!(e.ghost(CTX), None);
}

const EN: &str =
    "the\t100\ntea\t5\nhelp\t50\nhello\t30\ngo\t90\nwent\t60\ni\t200\nlove\t40\nyou\t150\n";

fn engine_en() -> Engine {
    let mut e = Engine::new(
        Box::new(Dachen),
        lex(LEX),
        Arc::new(EnglishLexicon::from_list(EN).unwrap()),
        EngineConfig::default(),
    );
    focus(&mut e, 0);
    e
}

fn focus(e: &mut Engine, caps: u32) {
    e.handle(ShellMsg::FocusIn {
        ctx: CTX,
        program: "test".into(),
        caps,
    });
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

fn preedit_cursor(r: &Response) -> u32 {
    r.actions
        .iter()
        .find_map(|a| match a {
            Action::Preedit { cursor, .. } => Some(*cursor),
            _ => None,
        })
        .expect("沒有 Preedit")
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

fn auto_correct_ni(e: &mut Engine) {
    type_str(e, "su3");
    let job = last_job(e);
    let best = job.candidates.iter().position(|c| c == "妳");
    assert!(best.is_some(), "候選應包含 妳：{:?}", job.candidates);
    let res = LlmResult {
        best,
        ..LlmResult::empty(&job)
    };
    assert!(e.apply_llm(res).is_some());
    assert_eq!(e.composition(CTX), "妳");
}

#[test]
fn tone_key_converts_syllable_and_pending_shows_raw_keys() {
    let mut e = engine();
    type_str(&mut e, "su3cl");
    assert_eq!(e.composition(CTX), "你cl");
    type_str(&mut e, "3");
    assert_eq!(e.composition(CTX), "你好");
}

#[test]
fn enter_commits_and_records_effect() {
    let mut e = engine();
    type_str(&mut e, "su3cl3");
    e.take_effects();
    let r = named(&mut e, NamedKey::Enter);
    assert!(r.handled);
    assert!(r.actions.contains(&Action::Commit("你好".into())));
    assert_eq!(e.composition(CTX), "");
    assert!(e.take_effects().iter().any(|f| matches!(
        f,
        Effect::Committed { text, record: true, .. } if text == "你好"
    )));
}

#[test]
fn keys_pass_through_when_composition_is_empty() {
    let mut e = engine();
    assert!(!named(&mut e, NamedKey::Enter).handled);
    assert!(!press(&mut e, KeyEvent::char(' ')).handled);
    assert!(!named(&mut e, NamedKey::Left).handled);
}

#[test]
fn password_field_disables_engine() {
    let mut e = engine();
    focus(&mut e, caps::PASSWORD);
    assert!(!press(&mut e, KeyEvent::char('s')).handled);
    assert_eq!(e.composition(CTX), "");
}

#[test]
fn chosen_candidate_survives_resegmentation() {
    let mut e = engine();
    type_str(&mut e, "su3");
    named(&mut e, NamedKey::Down);
    press(&mut e, KeyEvent::char('2'));
    assert_eq!(e.composition(CTX), "妳");
    type_str(&mut e, "cl3");
    assert_eq!(e.composition(CTX), "妳好");
}

#[test]
fn a_correction_reverted_twice_is_no_longer_applied() {
    let mut e = engine();
    for _ in 0..2 {
        auto_correct_ni(&mut e);
        named(&mut e, NamedKey::Backspace);
        named(&mut e, NamedKey::Escape);
    }
    type_str(&mut e, "su3");
    let job = last_job(&mut e);
    let best = job.candidates.iter().position(|c| c == "妳");
    assert!(
        e.apply_llm(LlmResult {
            best,
            ..LlmResult::empty(&job)
        })
        .is_none()
    );
    assert_eq!(e.composition(CTX), "你");
}

#[test]
fn reverted_corrections_from_history_block_the_same_correction() {
    let mut e = engine();
    e.set_reverted_corrections(HashMap::from([(("你".into(), "妳".into()), 1)]));
    auto_correct_ni(&mut e);
    named(&mut e, NamedKey::Backspace);
    named(&mut e, NamedKey::Escape);
    type_str(&mut e, "su3");
    let job = last_job(&mut e);
    let best = job.candidates.iter().position(|c| c == "妳");
    assert!(
        e.apply_llm(LlmResult {
            best,
            ..LlmResult::empty(&job)
        })
        .is_none()
    );
}

#[test]
fn backspace_right_after_auto_correction_reverts_it() {
    let mut e = engine();
    auto_correct_ni(&mut e);
    e.take_effects();
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "你");
    assert!(e.take_effects().iter().any(|f| matches!(
        f,
        Effect::AutoCorrectionReverted { from, to, .. } if from == "妳" && to == "你"
    )));
}

#[test]
fn backspace_after_more_typing_deletes_instead_of_reverting() {
    let mut e = engine();
    auto_correct_ni(&mut e);
    type_str(&mut e, "c");
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "妳");
}

#[test]
fn stale_llm_result_is_dropped() {
    let mut e = engine();
    type_str(&mut e, "su3");
    let old = last_job(&mut e);
    type_str(&mut e, "c");
    let res = LlmResult {
        best: Some(1),
        ghost: Some("！".into()),
        ..LlmResult::empty(&old)
    };
    assert!(e.apply_llm(res).is_none());
}

#[test]
fn empty_ghost_is_ignored() {
    let mut e = engine();
    type_str(&mut e, "su3");
    let job = last_job(&mut e);
    let res = LlmResult {
        ghost: Some(String::new()),
        ..LlmResult::empty(&job)
    };
    assert!(e.apply_llm(res).is_none());
}

#[test]
fn surrounding_cursor_inside_a_char_does_not_panic() {
    let mut e = engine();
    for cursor in [1, 99] {
        e.handle(ShellMsg::Surrounding {
            ctx: CTX,
            text: "你".into(),
            cursor,
        });
    }
}

#[test]
fn composition_length_is_bounded() {
    let mut e = engine_with(
        LEX,
        EngineConfig {
            max_raw_keys: 3,
            ..EngineConfig::default()
        },
    );
    for c in "ABCDEFGH".chars() {
        press(&mut e, KeyEvent::char(c));
        assert!(e.composition(CTX).chars().count() <= 3);
    }
}

#[test]
fn set_lexicon_invalidates_decoder_cache() {
    let mut e = engine();
    type_str(&mut e, "su3");
    assert_eq!(e.composition(CTX), "你");
    e.set_lexicon(lex("妳\tㄋㄧˇ\t1\n好\tㄏㄠˇ\t1\n八八\tㄅㄚ ㄅㄚ\t1\n"));
    type_str(&mut e, "cl3");
    assert_eq!(e.composition(CTX), "妳好");
}

#[test]
fn left_moves_by_syllable_and_preedit_cursor_follows() {
    let mut e = engine();
    type_str(&mut e, "su3cl3");
    assert_eq!(
        preedit_cursor(&named(&mut e, NamedKey::Left)),
        "你".len() as u32
    );
    assert_eq!(preedit_cursor(&named(&mut e, NamedKey::Left)), 0);
    assert_eq!(preedit_cursor(&named(&mut e, NamedKey::Left)), 0);
    assert_eq!(
        preedit_cursor(&named(&mut e, NamedKey::End)),
        "你好".len() as u32
    );
}

#[test]
fn typing_after_home_inserts_at_front() {
    let mut e = engine();
    type_str(&mut e, "cl3");
    named(&mut e, NamedKey::Home);
    type_str(&mut e, "su3");
    assert_eq!(e.composition(CTX), "你好");
}

#[test]
fn preedit_cursor_counts_raw_keys_of_pending_syllable() {
    let mut e = engine();
    type_str(&mut e, "cl3");
    named(&mut e, NamedKey::Home);
    press(&mut e, KeyEvent::char('s'));
    let r = press(&mut e, KeyEvent::char('u'));
    assert_eq!(e.composition(CTX), "su好");
    assert_eq!(preedit_cursor(&r), 2);
}

#[test]
fn delete_removes_char_after_cursor() {
    let mut e = engine();
    type_str(&mut e, "su3cl3");
    named(&mut e, NamedKey::Home);
    named(&mut e, NamedKey::Delete);
    assert_eq!(e.composition(CTX), "好");
    named(&mut e, NamedKey::End);
    assert!(named(&mut e, NamedKey::Delete).handled);
    assert_eq!(e.composition(CTX), "好");
}

#[test]
fn backspace_removes_whole_converted_char() {
    let mut e = engine();
    type_str(&mut e, "su3cl3");
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "你");
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "");
}

#[test]
fn backspace_removes_single_key_of_pending_syllable() {
    let mut e = engine();
    type_str(&mut e, "su3cl");
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "你c");
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "你");
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "");
}

#[test]
fn backspace_removes_single_char_of_english_word() {
    let mut e = engine();
    type_str(&mut e, "Hello");
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "Hell");
}

#[test]
fn backspace_in_middle_removes_char_before_cursor() {
    let mut e = engine();
    type_str(&mut e, "su3cl3");
    named(&mut e, NamedKey::Left);
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "好");
    assert_eq!(e.ctxs[&CTX].cursor, 0);
}

#[test]
fn backspace_after_chosen_candidate_removes_it() {
    let mut e = engine();
    type_str(&mut e, "su3");
    named(&mut e, NamedKey::Down);
    press(&mut e, KeyEvent::char('2'));
    type_str(&mut e, "cl3");
    assert_eq!(e.composition(CTX), "妳好");
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "妳");
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "");
}

fn ctrl(e: &mut Engine, c: char) -> Response {
    let shift = if c.is_ascii_punctuation() && !",.;'[]/".contains(c) {
        mods::SHIFT
    } else {
        0
    };
    press(
        e,
        KeyEvent {
            ch: Some(c),
            named: NamedKey::None,
            mods: mods::CTRL | shift,
        },
    )
}

#[test]
fn ctrl_punctuation_on_empty_composition_commits_fullwidth() {
    let mut e = engine();
    let r = ctrl(&mut e, ',');
    assert!(r.handled);
    assert!(r.actions.contains(&Action::Commit("，".into())));
    assert_eq!(e.composition(CTX), "");
    let r = ctrl(&mut e, '?');
    assert!(r.actions.contains(&Action::Commit("？".into())));
}

#[test]
fn ctrl_punctuation_joins_composition_and_commits_with_it() {
    let mut e = engine();
    type_str(&mut e, "su3");
    ctrl(&mut e, '!');
    type_str(&mut e, "cl3");
    ctrl(&mut e, '.');
    assert_eq!(e.composition(CTX), "你！好。");
    let r = named(&mut e, NamedKey::Enter);
    assert!(r.actions.contains(&Action::Commit("你！好。".into())));
}

#[test]
fn plain_symbol_keys_stay_halfwidth() {
    let mut e = engine();
    assert!(!press(&mut e, KeyEvent::char('?')).handled);
    type_str(&mut e, "su3cl3?");
    assert_eq!(e.composition(CTX), "你好?");
}

#[test]
fn comma_and_period_keys_stay_zhuyin() {
    let mut e = engine();
    type_str(&mut e, "su3,.");
    assert_eq!(e.composition(CTX), "你,.");
}

#[test]
fn other_ctrl_shortcuts_commit_and_pass_through() {
    let mut e = engine();
    type_str(&mut e, "su3");
    let r = ctrl(&mut e, 'c');
    assert!(!r.handled);
    assert!(r.actions.contains(&Action::Commit("你".into())));
}

#[test]
fn ctrl_bracket_is_left_to_terminals() {
    let mut e = engine();
    focus(&mut e, caps::TERMINAL);
    assert!(!ctrl(&mut e, '[').handled);
    let r = ctrl(&mut e, ',');
    assert!(r.actions.contains(&Action::Commit("，".into())));
    focus(&mut e, 0);
    let r = ctrl(&mut e, '[');
    assert!(r.actions.contains(&Action::Commit("「".into())));
}

#[test]
fn ctrl_punctuation_closes_the_candidate_window() {
    let mut e = engine();
    type_str(&mut e, "su3");
    named(&mut e, NamedKey::Down);
    ctrl(&mut e, ',');
    assert!(e.ctxs[&CTX].cand.is_none());
    assert_eq!(e.composition(CTX), "你，");
}

#[test]
fn backspace_removes_punctuation() {
    let mut e = engine();
    type_str(&mut e, "su3");
    ctrl(&mut e, '.');
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "你");
}

#[test]
fn tab_toggles_punctuation_width() {
    let mut e = engine();
    type_str(&mut e, "su3");
    ctrl(&mut e, '?');
    named(&mut e, NamedKey::Tab);
    assert_eq!(e.composition(CTX), "你?");
    named(&mut e, NamedKey::Tab);
    assert_eq!(e.composition(CTX), "你？");
}

#[test]
fn punctuation_is_not_recorded_as_a_word() {
    let mut e = engine();
    type_str(&mut e, "su3cl3");
    ctrl(&mut e, '.');
    e.take_effects();
    named(&mut e, NamedKey::Enter);
    assert!(e.take_effects().iter().any(|f| matches!(
        f,
        Effect::Committed { words, .. } if words == &["你好".to_string()]
    )));
}

#[test]
fn backspace_at_start_does_nothing() {
    let mut e = engine();
    type_str(&mut e, "su3");
    named(&mut e, NamedKey::Home);
    assert!(named(&mut e, NamedKey::Backspace).handled);
    assert_eq!(e.composition(CTX), "你");
}

#[test]
fn edit_before_chosen_word_keeps_it_locked() {
    let mut e = engine();
    type_str(&mut e, "su3");
    named(&mut e, NamedKey::Down);
    press(&mut e, KeyEvent::char('2'));
    named(&mut e, NamedKey::Home);
    type_str(&mut e, "cl3");
    assert_eq!(e.composition(CTX), "好妳");
}

#[test]
fn ghost_only_requested_and_shown_at_end() {
    let mut e = engine();
    type_str(&mut e, "cl3");
    named(&mut e, NamedKey::Home);
    type_str(&mut e, "su3");
    let job = last_job(&mut e);
    assert!(!job.want_prediction);
    let res = LlmResult {
        ghost: Some("！".into()),
        ..LlmResult::empty(&job)
    };
    assert!(e.apply_llm(res).is_none());

    named(&mut e, NamedKey::End);
    type_str(&mut e, "cl3");
    assert!(last_job(&mut e).want_prediction);
}

#[test]
fn correction_and_ghost_can_arrive_separately() {
    let mut e = engine();
    type_str(&mut e, "su3");
    let job = last_job(&mut e);
    assert!(job.want_prediction);
    let best = job.candidates.iter().position(|c| c == "妳");
    let fix = LlmResult {
        best,
        ..LlmResult::empty(&job)
    };
    assert!(e.apply_llm(fix).is_some());
    let ghost = LlmResult {
        ghost: Some("好".into()),
        ..LlmResult::empty(&job)
    };
    assert!(e.apply_llm(ghost).is_some());
    assert_eq!(e.composition(CTX), "妳");
    assert_eq!(e.ctxs[&CTX].ghost.as_deref(), Some("好"));
}

fn with_ghost(e: &mut Engine, ghost: &str, breaks: Vec<usize>) {
    type_str(e, "su3");
    let job = last_job(e);
    let res = LlmResult {
        ghost: Some(ghost.into()),
        ghost_breaks: breaks,
        ..LlmResult::empty(&job)
    };
    assert!(e.apply_llm(res).is_some());
}

fn shift_right(e: &mut Engine) -> Response {
    press(
        e,
        KeyEvent {
            mods: mods::SHIFT,
            ..KeyEvent::named(NamedKey::Right)
        },
    )
}

fn commits(r: &Response) -> Vec<&str> {
    r.actions
        .iter()
        .filter_map(|a| match a {
            Action::Commit(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn shift_right_accepts_the_ghost_one_word_at_a_time() {
    let mut e = engine();
    with_ghost(&mut e, "明天去吃飯", vec![2, 3]);
    assert_eq!(commits(&shift_right(&mut e)), ["你明天"]);
    assert_eq!(e.ghost(CTX).as_deref(), Some("去吃飯"));
    assert_eq!(commits(&shift_right(&mut e)), ["去"]);
    assert_eq!(e.ghost(CTX).as_deref(), Some("吃飯"));
    assert_eq!(commits(&named(&mut e, NamedKey::Right)), ["吃飯"]);
    assert_eq!(e.ghost(CTX), None);
}

#[test]
fn shift_right_without_breaks_accepts_the_whole_ghost() {
    let mut e = engine();
    with_ghost(&mut e, "明天", vec![]);
    assert_eq!(commits(&shift_right(&mut e)), ["你明天"]);
    assert_eq!(e.ghost(CTX), None);
}

#[test]
fn typing_after_a_partial_accept_drops_the_rest_of_the_ghost() {
    let mut e = engine();
    with_ghost(&mut e, "明天去", vec![2]);
    shift_right(&mut e);
    let r = press(&mut e, KeyEvent::char('s'));
    assert!(r.handled);
    assert_eq!(e.ghost(CTX), None);
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, Action::Preedit { .. }))
    );
    assert_eq!(e.composition(CTX), "s");
}

#[test]
fn other_keys_after_a_partial_accept_still_reach_the_app() {
    let mut e = engine();
    with_ghost(&mut e, "明天去", vec![2]);
    shift_right(&mut e);
    assert!(!named(&mut e, NamedKey::Enter).handled);
    assert_eq!(e.ghost(CTX), None);
}

#[test]
fn a_phrase_the_user_types_often_is_shown_without_asking_the_model() {
    let mut e = engine();
    e.set_phrases(PhraseBook::new(&["你好嗎朋友"; 3]));
    type_str(&mut e, "su3cl3");
    assert_eq!(e.ghost(CTX).as_deref(), Some("嗎朋友"));
    assert!(!last_job(&mut e).want_prediction);
    assert_eq!(commits(&named(&mut e, NamedKey::Right)), ["你好嗎朋友"]);
}

#[test]
fn ghost_not_requested_after_latin_text() {
    let mut e = engine();
    type_str(&mut e, "su3");
    type_str(&mut e, "Ab");
    assert!(!last_job(&mut e).want_prediction);
}

#[test]
fn ghost_not_requested_while_last_syllable_is_pending() {
    let mut e = engine();
    type_str(&mut e, "su3cl");
    assert!(!last_job(&mut e).want_prediction);
    type_str(&mut e, "3");
    assert!(last_job(&mut e).want_prediction);
}

#[test]
fn llm_candidates_change_one_word_at_a_time() {
    let mut e = engine_with(LEX_SPLIT, EngineConfig::default());
    type_str(&mut e, "su3cl3");
    assert_eq!(last_job(&mut e).candidates, ["你好", "妳好", "你郝"]);
}

#[test]
fn llm_jobs_carry_rising_decoder_costs() {
    let mut e = engine_with(LEX_SPLIT, EngineConfig::default());
    type_str(&mut e, "su3cl3");
    let job = last_job(&mut e);
    let costs: Vec<f32> = job.costs.iter().map(|c| c.unwrap()).collect();
    assert_eq!(costs.len(), job.candidates.len());
    assert!(costs.windows(2).all(|w| w[0] <= w[1]));
}

const LEX_CROWD: &str = "舊址\tㄐㄧㄡˋ ㄓˇ\t50\n就\tㄐㄧㄡˋ\t10\n舊\tㄐㄧㄡˋ\t5\n只\tㄓˇ\t10\n址\tㄓˇ\t1\n計\tㄐㄧˋ\t10\n技\tㄐㄧˋ\t10\n際\tㄐㄧˋ\t10\n記\tㄐㄧˋ\t10\n紀\tㄐㄧˋ\t10\n季\tㄐㄧˋ\t10\n寄\tㄐㄧˋ\t10\n劑\tㄐㄧˋ\t10\n";

#[test]
fn a_word_split_into_characters_reaches_the_model_past_tied_endings() {
    let mut e = engine_with(LEX_CROWD, EngineConfig::default());
    type_str(&mut e, "ru.453ru4");
    let job = last_job(&mut e);
    let ending = job.candidates[0].chars().last().unwrap();
    assert!(job.candidates[0].starts_with("舊址"));
    assert!(
        job.candidates.iter().any(|c| *c == format!("就只{ending}")),
        "{:?}",
        job.candidates
    );
}

#[test]
fn an_accepted_edit_is_refined_a_bounded_number_of_times() {
    let mut e = engine_with(LEX_CROWD, EngineConfig::default());
    type_str(&mut e, "ru.453ru4");
    let mut job = last_job(&mut e);
    for _ in 0..REFINE_ROUNDS {
        let best = job.candidates.iter().position(|c| c != &job.candidates[0]);
        assert!(
            e.apply_llm(LlmResult {
                best,
                ..LlmResult::empty(&job)
            })
            .is_some()
        );
        job = last_job(&mut e);
        assert_eq!(job.candidates[0], e.composition(CTX));
    }
    let best = job.candidates.iter().position(|c| c != &job.candidates[0]);
    assert!(
        e.apply_llm(LlmResult {
            best,
            ..LlmResult::empty(&job)
        })
        .is_some()
    );
    assert!(
        !e.take_effects().iter().any(|f| matches!(f, Effect::Llm(_))),
        "修正輪數應有上限"
    );
}

#[test]
fn a_new_key_resets_the_refinement_rounds() {
    let mut e = engine_with(LEX_CROWD, EngineConfig::default());
    type_str(&mut e, "ru.453");
    for _ in 0..REFINE_ROUNDS {
        let job = last_job(&mut e);
        let best = job.candidates.iter().position(|c| c != &job.candidates[0]);
        e.apply_llm(LlmResult {
            best,
            ..LlmResult::empty(&job)
        });
    }
    type_str(&mut e, "ru4");
    let job = last_job(&mut e);
    let best = job.candidates.iter().position(|c| c != &job.candidates[0]);
    assert!(
        e.apply_llm(LlmResult {
            best,
            ..LlmResult::empty(&job)
        })
        .is_some()
    );
    assert!(e.take_effects().iter().any(|f| matches!(f, Effect::Llm(_))));
}

#[test]
fn llm_candidates_respect_limit() {
    let mut e = engine_with(
        LEX_SPLIT,
        EngineConfig {
            max_llm_candidates: 2,
            ..EngineConfig::default()
        },
    );
    type_str(&mut e, "su3cl3");
    assert_eq!(last_job(&mut e).candidates, ["你好", "妳好"]);
}
const LEX_WORD: &str =
    "天氣\tㄊㄧㄢ ㄑㄧˋ\t50\n天\tㄊㄧㄢ\t10\n添\tㄊㄧㄢ\t5\n氣\tㄑㄧˋ\t10\n器\tㄑㄧˋ\t5\n";

fn segment_texts(e: &Engine) -> Vec<String> {
    e.ctxs[&CTX]
        .segments
        .iter()
        .map(|g| g.text.clone())
        .collect()
}

fn candidate_items(r: &Response) -> Vec<String> {
    r.actions
        .iter()
        .find_map(|a| match a {
            Action::Candidates { items, .. } => Some(items.clone()),
            _ => None,
        })
        .expect("沒有 Candidates")
}

#[test]
fn down_on_an_english_word_lists_corrections_and_completions() {
    let mut e = engine_en();
    type_str(&mut e, "teh");
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidate_items(&r), ["teh", "the", "tea"]);
}

#[test]
fn down_on_a_pending_syllable_also_offers_english_completions() {
    let mut e = engine_en();
    type_str(&mut e, "hel");
    let r = named(&mut e, NamedKey::Down);
    let items = candidate_items(&r);
    assert_eq!(items[..2], ["help", "hello"]);
    assert!(items.len() > 2, "中文候選應排在英文後面：{items:?}");
    press(&mut e, KeyEvent::char('2'));
    assert_eq!(e.composition(CTX), "hello");
    assert_eq!(segment_texts(&e), ["hello"]);
}

#[test]
fn choosing_an_english_candidate_replaces_the_word_without_recording_it() {
    let mut e = engine_en();
    type_str(&mut e, "teh");
    named(&mut e, NamedKey::Down);
    e.take_effects();
    press(&mut e, KeyEvent::char('2'));
    assert_eq!(e.composition(CTX), "the");
    assert!(
        !e.take_effects()
            .iter()
            .any(|f| matches!(f, Effect::CandidateChosen { .. }))
    );
    type_str(&mut e, " go");
    assert_eq!(e.composition(CTX), "the go");
}

#[test]
fn english_candidates_include_completions_forms_and_keep_case() {
    let mut e = engine_en();
    type_str(&mut e, "Teh");
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidate_items(&r), ["Teh", "The", "Tea"]);
    named(&mut e, NamedKey::Escape);
    named(&mut e, NamedKey::Escape);
    type_str(&mut e, "went");
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidate_items(&r), ["went", "go"]);
}

#[test]
fn pronoun_i_and_sentence_starts_are_capitalized() {
    let mut e = engine_en();
    type_str(&mut e, "i love you");
    assert_eq!(e.composition(CTX), "I love you");
    named(&mut e, NamedKey::Escape);
    type_str(&mut e, "su3cl3");
    ctrl(&mut e, '.');
    type_str(&mut e, "the");
    assert_eq!(e.composition(CTX), "你好。The");
    named(&mut e, NamedKey::Escape);
    type_str(&mut e, "su3cl3the");
    assert_eq!(e.composition(CTX), "你好the");
}

fn surrounding(e: &mut Engine, text: &str) {
    e.handle(ShellMsg::Surrounding {
        ctx: CTX,
        text: text.into(),
        cursor: text.len() as u32,
    });
}

#[test]
fn known_context_primes_the_model_when_nothing_is_being_typed() {
    let mut e = engine();
    e.take_effects();
    surrounding(&mut e, "你好");
    let job = last_job(&mut e);
    assert!(job.is_priming());
    assert_eq!(job.context, "你好");

    type_str(&mut e, "su3");
    e.take_effects();
    surrounding(&mut e, "你好嗎");
    assert!(e.take_effects().is_empty());
}

#[test]
fn priming_is_skipped_without_context_a_model_or_for_private_fields() {
    let mut e = engine();
    e.take_effects();
    focus(&mut e, 0);
    assert!(e.take_effects().is_empty());

    let off = EngineConfig {
        enable_llm: false,
        ..EngineConfig::default()
    };
    let mut e = engine_with(LEX, off);
    e.take_effects();
    surrounding(&mut e, "你好");
    assert!(e.take_effects().is_empty());

    let mut e = engine();
    focus(&mut e, caps::PASSWORD);
    e.take_effects();
    surrounding(&mut e, "你好");
    assert!(e.take_effects().is_empty());
}

#[test]
fn committed_context_starts_a_sentence() {
    let mut e = engine_en();
    e.handle(ShellMsg::Surrounding {
        ctx: CTX,
        text: "Done. ".into(),
        cursor: 6,
    });
    type_str(&mut e, "the");
    assert_eq!(e.composition(CTX), "The");
}

#[test]
fn llm_can_switch_a_finished_english_word_and_backspace_reverts_it() {
    let mut e = engine_en();
    type_str(&mut e, "went the");
    let job = last_job(&mut e);
    let best = job.candidates.iter().position(|c| c == "go the");
    assert!(best.is_some(), "應有 go 的候選：{:?}", job.candidates);
    let res = LlmResult {
        best,
        ..LlmResult::empty(&job)
    };
    assert!(e.apply_llm(res).is_some());
    assert_eq!(e.composition(CTX), "go the");
    assert!(e.ctxs[&CTX].segments[0].auto_corrected);
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "went the");
}

#[test]
fn the_word_being_typed_is_not_sent_for_english_variants() {
    let mut e = engine_en();
    type_str(&mut e, "the went");
    let job = last_job(&mut e);
    assert!(
        !job.candidates.iter().any(|c| c.ends_with("go")),
        "{:?}",
        job.candidates
    );
}

#[test]
fn down_in_the_middle_picks_the_english_word_after_the_cursor() {
    let mut e = engine_en();
    type_str(&mut e, "teh su3");
    named(&mut e, NamedKey::Home);
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidate_items(&r), ["teh", "the", "tea"]);
}

#[test]
fn down_before_a_space_falls_back_to_the_word_before_the_cursor() {
    let mut e = engine_en();
    type_str(&mut e, "teh su3");
    named(&mut e, NamedKey::Home);
    for _ in 0..3 {
        named(&mut e, NamedKey::Right);
    }
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidate_items(&r), ["teh", "the", "tea"]);
}

#[test]
fn down_in_the_middle_picks_the_chinese_after_the_cursor() {
    let mut e = engine_en();
    type_str(&mut e, "teh su3");
    named(&mut e, NamedKey::Home);
    for _ in 0..4 {
        named(&mut e, NamedKey::Right);
    }
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidate_items(&r)[0], "你");
}

#[test]
fn chinese_candidates_win_when_the_cursor_ends_a_syllable() {
    let mut e = engine_en();
    type_str(&mut e, "su3");
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidate_items(&r)[0], "你");
}

#[test]
fn segment_penalty_groups_characters_into_words() {
    let src = format!("{LEX_SPLIT}你好\tㄋㄧˇ ㄏㄠˇ\t3\n");
    let mut e = engine_with(&src, EngineConfig::default());
    type_str(&mut e, "su3cl3");
    assert_eq!(segment_texts(&e), ["你好"]);

    let mut flat = engine_with(
        &src,
        EngineConfig {
            decode: DecodeConfig::default(),
            ..EngineConfig::default()
        },
    );
    type_str(&mut flat, "su3cl3");
    assert_eq!(segment_texts(&flat), ["你", "好"]);
}

#[test]
fn candidate_window_lists_single_chars_before_the_end_and_after_the_cursor_elsewhere() {
    let mut e = engine_with(LEX_WORD, EngineConfig::default());
    type_str(&mut e, "wu0 fu4");
    assert_eq!(segment_texts(&e), ["天氣"]);
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidate_items(&r), ["氣", "器", "ㄑㄧˋ"]);
    named(&mut e, NamedKey::Escape);
    named(&mut e, NamedKey::Left);
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidate_items(&r), ["氣", "器", "ㄑㄧˋ"]);
    named(&mut e, NamedKey::Escape);
    named(&mut e, NamedKey::Home);
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidate_items(&r), ["天", "添", "ㄊㄧㄢ"]);
}

#[test]
fn the_zhuyin_itself_can_be_picked_and_is_kept_out_of_history() {
    let mut e = engine_with(LEX_WORD, EngineConfig::default());
    type_str(&mut e, "wu0 fu4");
    named(&mut e, NamedKey::Down);
    type_str(&mut e, "3");
    assert_eq!(e.composition(CTX), "天ㄑㄧˋ");
    let r = named(&mut e, NamedKey::Enter);
    assert_eq!(commits(&r), ["天ㄑㄧˋ"]);
    let effects = e.take_effects();
    assert!(
        !effects
            .iter()
            .any(|f| matches!(f, Effect::CandidateChosen { .. }))
    );
    let words = effects.iter().find_map(|f| match f {
        Effect::Committed { words, .. } => Some(words.clone()),
        _ => None,
    });
    assert_eq!(words, Some(vec!["天".to_string()]));
    assert!(e.ctxs[&CTX].learned_words(&*lex(LEX_WORD)).is_empty());
}

const LEX_HOMOPHONES: &str =
    "再\tㄗㄞˋ\t100\n在\tㄗㄞˋ\t90\n他\tㄊㄚ\t100\n見\tㄐㄧㄢˋ\t100\n建\tㄐㄧㄢˋ\t90\n";

fn bigram_engine(pairs: &[(&str, &str)]) -> Engine {
    let base = MemLexicon::from_tsv(LEX_HOMOPHONES).unwrap();
    let lex = base.with_bigrams(
        pairs
            .iter()
            .map(|&(a, b)| ((a.to_string(), b.to_string()), 3.0))
            .collect(),
    );
    let mut e = Engine::new(
        Box::new(Dachen),
        Arc::new(lex),
        Arc::new(EnglishLexicon::default()),
        EngineConfig::default(),
    );
    focus(&mut e, 0);
    e
}

#[test]
fn candidates_follow_the_word_before_them() {
    let mut e = bigram_engine(&[("他", "在")]);
    type_str(&mut e, "w8 y94");
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidate_items(&r)[..2], ["在", "再"]);

    let mut plain = bigram_engine(&[]);
    type_str(&mut plain, "w8 y94");
    let r = named(&mut plain, NamedKey::Down);
    assert_eq!(candidate_items(&r)[..2], ["再", "在"]);
}

#[test]
fn candidates_follow_the_word_after_them() {
    let mut e = bigram_engine(&[("建", "他")]);
    type_str(&mut e, "ru04w8 ");
    named(&mut e, NamedKey::Home);
    let r = named(&mut e, NamedKey::Down);
    assert_eq!(candidate_items(&r)[..2], ["建", "見"]);
}

#[test]
fn text_before_the_composition_steers_the_first_word() {
    let mut e = bigram_engine(&[("他", "在")]);
    e.handle(ShellMsg::Surrounding {
        ctx: CTX,
        text: "他".into(),
        cursor: 3,
    });
    type_str(&mut e, "y94");
    assert_eq!(segment_texts(&e), ["在"]);

    let mut other = bigram_engine(&[("他", "在")]);
    type_str(&mut other, "y94");
    assert_eq!(segment_texts(&other), ["再"]);
}

#[test]
fn editing_one_char_keeps_word_bound() {
    let mut e = engine_with(LEX_WORD, EngineConfig::default());
    type_str(&mut e, "wu0 fu4");
    named(&mut e, NamedKey::Home);
    named(&mut e, NamedKey::Down);
    press(&mut e, KeyEvent::char('2'));
    assert_eq!(segment_texts(&e), ["添氣"]);
    assert!(e.ctxs[&CTX].segments[0].locked);
    assert_eq!(e.ctxs[&CTX].cursor, e.ctxs[&CTX].stops[1]);

    named(&mut e, NamedKey::End);
    named(&mut e, NamedKey::Down);
    press(&mut e, KeyEvent::char('2'));
    assert_eq!(segment_texts(&e), ["添器"]);
    assert!(e.take_effects().iter().any(|f| matches!(
        f,
        Effect::CandidateChosen { zhuyin, chosen, .. } if zhuyin == "ㄑㄧˋ" && chosen == "器"
    )));
}

fn learned(e: &mut Engine) -> Vec<(String, String)> {
    e.take_effects()
        .into_iter()
        .filter_map(|f| match f {
            Effect::WordLearned { zhuyin, text, .. } => Some((zhuyin, text)),
            _ => None,
        })
        .collect()
}

#[test]
fn choosing_characters_that_form_a_new_word_learns_it() {
    let mut e = engine_with(LEX_WORD, EngineConfig::default());
    type_str(&mut e, "wu0 fu4");
    named(&mut e, NamedKey::Home);
    named(&mut e, NamedKey::Down);
    press(&mut e, KeyEvent::char('2'));
    e.take_effects();
    named(&mut e, NamedKey::Enter);
    assert_eq!(
        learned(&mut e),
        [("ㄊㄧㄢ ㄑㄧˋ".to_string(), "添氣".to_string())]
    );
}

#[test]
fn known_words_and_untouched_text_are_not_learned() {
    let mut e = engine_with(LEX_WORD, EngineConfig::default());
    type_str(&mut e, "wu0 fu4");
    named(&mut e, NamedKey::Enter);
    assert!(learned(&mut e).is_empty());
    type_str(&mut e, "wu0 fu4");
    named(&mut e, NamedKey::Down);
    press(&mut e, KeyEvent::char('1'));
    named(&mut e, NamedKey::Enter);
    assert!(learned(&mut e).is_empty());
}

#[test]
fn choosing_a_candidate_moves_cursor_past_the_word() {
    let mut e = engine_with(LEX_SPLIT, EngineConfig::default());
    type_str(&mut e, "su3cl3");
    named(&mut e, NamedKey::Left);
    named(&mut e, NamedKey::Down);
    press(&mut e, KeyEvent::char('2'));
    assert_eq!(e.composition(CTX), "你郝");
    assert_eq!(e.ctxs[&CTX].cursor, e.ctxs[&CTX].raw.len());
}

fn candidate_selected(r: &Response) -> u32 {
    r.actions
        .iter()
        .find_map(|a| match a {
            Action::Candidates { selected, .. } => Some(*selected),
            _ => None,
        })
        .expect("沒有 Candidates")
}

#[test]
fn left_and_right_switch_candidate_pages() {
    let mut e = engine_with(LEX_WORD, EngineConfig::default());
    type_str(&mut e, "wu0 fu4");
    named(&mut e, NamedKey::Down);
    let items: Vec<Candidate> = (0..20)
        .map(|i| Candidate {
            text: format!("字{i}"),
            raw: 0..2,
            syllables: 1,
            cost: 0.0,
        })
        .collect();
    e.ctxs.get_mut(&CTX).unwrap().cand = Some(CandMode { items, selected: 4 });
    let r = named(&mut e, NamedKey::Right);
    assert_eq!(candidate_selected(&r), 9);
    let r = named(&mut e, NamedKey::Right);
    assert_eq!(candidate_selected(&r), 18);
    let r = named(&mut e, NamedKey::Right);
    assert_eq!(candidate_selected(&r), 18);
    let r = named(&mut e, NamedKey::Left);
    assert_eq!(candidate_selected(&r), 9);
    let r = named(&mut e, NamedKey::Left);
    assert_eq!(candidate_selected(&r), 0);
    let r = named(&mut e, NamedKey::Left);
    assert_eq!(candidate_selected(&r), 0);
    assert_eq!(e.ctxs[&CTX].cursor, e.ctxs[&CTX].raw.len());
}

#[test]
fn llm_can_change_several_words_and_backspace_reverts_all() {
    let mut e = engine_with(LEX_SPLIT, EngineConfig::default());
    type_str(&mut e, "su3cl3");
    for want in ["妳好", "妳郝"] {
        let job = last_job(&mut e);
        let best = job.candidates.iter().position(|c| c == want);
        assert!(best.is_some(), "候選應包含 {want}：{:?}", job.candidates);
        assert!(
            e.apply_llm(LlmResult {
                best,
                ..LlmResult::empty(&job)
            })
            .is_some()
        );
    }
    assert_eq!(e.composition(CTX), "妳郝");

    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "你好");
    assert!(e.take_effects().iter().any(|f| matches!(
        f,
        Effect::AutoCorrectionReverted { from, to, .. } if from == "妳郝" && to == "你好"
    )));
}

const LEX_CHONG: &str = "蟲\tㄔㄨㄥˊ\t20\n崇\tㄔㄨㄥˊ\t10\n重\tㄔㄨㄥˊ\t5\n\
                         新\tㄒㄧㄣ\t30\n心\tㄒㄧㄣ\t30\n重新\tㄔㄨㄥˊ ㄒㄧㄣ\t3000\n";

fn pick_auto(e: &mut Engine, want: &str) {
    pick_while_typing(e, want, want);
}

fn pick_while_typing(e: &mut Engine, candidate: &str, shown: &str) {
    let job = last_job(e);
    let best = job.candidates.iter().position(|c| c == candidate);
    assert!(
        best.is_some(),
        "候選應包含 {candidate}：{:?}",
        job.candidates
    );
    let res = LlmResult {
        best,
        ..LlmResult::empty(&job)
    };
    assert!(e.apply_llm(res).is_some());
    assert_eq!(e.composition(CTX), shown);
}

#[test]
fn llm_edit_on_a_lone_syllable_does_not_pin_a_longer_word() {
    let mut e = engine_with(LEX_CHONG, EngineConfig::default());
    type_str(&mut e, "tj/6");
    pick_auto(&mut e, "崇");
    type_str(&mut e, "vup ");
    assert_eq!(e.composition(CTX), "重新");
}

#[test]
fn llm_edit_survives_when_the_word_is_not_absorbed() {
    let lex = LEX_CHONG.replace("重新\tㄔㄨㄥˊ ㄒㄧㄣ\t3000\n", "");
    let mut e = engine_with(&lex, EngineConfig::default());
    type_str(&mut e, "tj/6");
    pick_auto(&mut e, "崇");
    type_str(&mut e, "vup ");
    assert!(
        e.composition(CTX).starts_with('崇'),
        "{}",
        e.composition(CTX)
    );
}

const LEX_JIA: &str = "家\tㄐㄧㄚ\t20\n加\tㄐㄧㄚ\t10\n劇\tㄐㄩˋ\t10\n具\tㄐㄩˋ\t10\n\
                       家具\tㄐㄧㄚ ㄐㄩˋ\t50\n加劇\tㄐㄧㄚ ㄐㄩˋ\t40\n";

#[test]
fn llm_edit_survives_when_the_longer_word_is_about_as_likely() {
    let mut e = engine_with(LEX_JIA, EngineConfig::default());
    type_str(&mut e, "ru8 ");
    pick_auto(&mut e, "加");
    type_str(&mut e, "rm4");
    assert_eq!(e.composition(CTX), "加劇");
}

#[test]
fn llm_edit_survives_when_many_homophones_crowd_the_alternatives() {
    let ji: String = "計技際記紀季繼寄祭濟劑既忌覬冀驥績跡寂薊"
        .chars()
        .map(|c| format!("{c}\tㄐㄧˋ\t50\n"))
        .collect();
    let lex = format!(
        "都\tㄉㄡ\t200\n兜\tㄉㄡ\t10\n懶\tㄌㄢˇ\t100\n攬\tㄌㄢˇ\t120\n兜攬\tㄉㄡ ㄌㄢˇ\t150\n{ji}"
    );
    let mut e = engine_with(&lex, EngineConfig::default());
    type_str(&mut e, "2. x03ru");
    pick_while_typing(&mut e, "都懶", "都懶ru");
    type_str(&mut e, "4");
    assert!(
        e.composition(CTX).starts_with("都懶"),
        "{}",
        e.composition(CTX)
    );
}

#[test]
fn half_typed_syllable_does_not_flip_the_finished_word() {
    let lex = "並\tㄅㄧㄥˋ\t20\n病\tㄅㄧㄥˋ\t10\n病號\tㄅㄧㄥˋ ㄏㄠˋ\t50\n好\tㄏㄠˇ\t30\n";
    let mut e = engine_with(lex, EngineConfig::default());
    type_str(&mut e, "1u/4");
    assert_eq!(e.composition(CTX), "並");
    type_str(&mut e, "cl");
    assert!(
        e.composition(CTX).starts_with('並'),
        "{}",
        e.composition(CTX)
    );
    type_str(&mut e, "4");
    assert_eq!(e.composition(CTX), "病號");
}

#[test]
fn llm_candidates_keep_locked_words() {
    let mut e = engine_with(LEX_SPLIT, EngineConfig::default());
    type_str(&mut e, "su3");
    named(&mut e, NamedKey::Down);
    press(&mut e, KeyEvent::char('2'));
    type_str(&mut e, "cl3");
    assert_eq!(last_job(&mut e).candidates, ["妳好", "妳郝"]);
}

#[test]
fn inserting_inside_a_bound_word_keeps_both_halves() {
    let mut e = engine_with(LEX_WORD, EngineConfig::default());
    type_str(&mut e, "wu0 fu4");
    named(&mut e, NamedKey::Home);
    named(&mut e, NamedKey::Down);
    press(&mut e, KeyEvent::char('2'));
    assert_eq!(segment_texts(&e), ["添氣"]);
    named(&mut e, NamedKey::Home);
    named(&mut e, NamedKey::Right);
    type_str(&mut e, "wu0 ");
    assert_eq!(e.composition(CTX), "添天氣");
    assert!(e.ctxs[&CTX].segments[0].locked);
}

#[test]
fn deleting_inside_a_bound_word_keeps_the_rest() {
    let mut e = engine_with(LEX_WORD, EngineConfig::default());
    type_str(&mut e, "wu0 fu4");
    named(&mut e, NamedKey::Home);
    named(&mut e, NamedKey::Down);
    press(&mut e, KeyEvent::char('2'));
    named(&mut e, NamedKey::End);
    named(&mut e, NamedKey::Backspace);
    assert_eq!(e.composition(CTX), "添");
    assert!(e.ctxs[&CTX].segments[0].locked);
}

#[test]
fn toggling_back_to_chinese_covers_the_whole_toggled_run() {
    let mut e = engine();
    type_str(&mut e, "su3");
    named(&mut e, NamedKey::Tab);
    assert_eq!(e.composition(CTX), "su3");
    named(&mut e, NamedKey::Tab);
    assert_eq!(e.composition(CTX), "你");
}

#[test]
fn tab_skips_trailing_space_and_toggles_the_word() {
    let mut e = engine_with(LEX, EngineConfig::default());
    type_str(&mut e, "su3 ");
    let before = e.composition(CTX);
    named(&mut e, NamedKey::Tab);
    assert_ne!(e.composition(CTX), before);
    assert!(e.composition(CTX).starts_with("su3"));
}

#[test]
fn least_recently_used_context_is_evicted_at_the_limit() {
    let mut e = engine_with(
        LEX,
        EngineConfig {
            max_contexts: 2,
            ..EngineConfig::default()
        },
    );
    let key = |e: &mut Engine, ctx, c| {
        e.handle(ShellMsg::Key {
            ctx,
            key: KeyEvent::char(c),
        })
    };
    key(&mut e, 2, 's');
    key(&mut e, CTX, 's');
    key(&mut e, 3, 's');
    assert_eq!(e.ctxs.len(), 2);
    assert_eq!(e.composition(CTX), "s");
    assert_eq!(e.composition(3), "s");
    assert_eq!(e.composition(2), "");
}

fn committed(e: &mut Engine) -> Vec<(Vec<String>, bool)> {
    e.take_effects()
        .into_iter()
        .filter_map(|f| match f {
            Effect::Committed { words, record, .. } => Some((words, record)),
            _ => None,
        })
        .collect()
}

#[test]
fn commit_reports_chinese_words_without_raw_keys() {
    let mut e = engine_with(LEX_WORD, EngineConfig::default());
    type_str(&mut e, "wu0 fu4");
    press(&mut e, KeyEvent::char('A'));
    e.take_effects();
    named(&mut e, NamedKey::Enter);
    assert_eq!(committed(&mut e), [(vec!["天氣".to_string()], true)]);
}

#[test]
fn pending_and_ascii_segments_are_not_words() {
    let mut e = engine_with(LEX_SPLIT, EngineConfig::default());
    type_str(&mut e, "su3cl");
    e.take_effects();
    named(&mut e, NamedKey::Enter);
    assert_eq!(committed(&mut e), [(vec!["你".to_string()], true)]);
}

#[test]
fn terminals_are_not_recorded_or_sent_to_the_llm() {
    let mut e = engine();
    focus(&mut e, caps::TERMINAL);
    type_str(&mut e, "su3");
    assert!(!e.take_effects().iter().any(|f| matches!(f, Effect::Llm(_))));
    named(&mut e, NamedKey::Enter);
    assert_eq!(committed(&mut e), [(vec!["你".to_string()], false)]);
}

fn focus_program(e: &mut Engine, program: &str) {
    e.handle(ShellMsg::FocusIn {
        ctx: CTX,
        program: program.into(),
        caps: 0,
    });
}

#[test]
fn terminals_are_recognised_by_program_name_even_without_the_flag() {
    let mut e = engine();
    focus_program(&mut e, "org.kde.konsole");
    type_str(&mut e, "su3");
    assert!(!e.take_effects().iter().any(|f| matches!(f, Effect::Llm(_))));
    named(&mut e, NamedKey::Enter);
    assert_eq!(committed(&mut e), [(vec!["你".to_string()], false)]);
    let r = ctrl(&mut e, '[');
    assert!(!r.handled);
}

#[test]
fn password_managers_are_recognised_by_program_name() {
    let mut e = engine();
    focus_program(&mut e, "org.keepassxc.KeePassXC");
    type_str(&mut e, "su3");
    assert!(!e.take_effects().iter().any(|f| matches!(f, Effect::Llm(_))));
    named(&mut e, NamedKey::Enter);
    assert_eq!(committed(&mut e), [(vec!["你".to_string()], false)]);
}

#[test]
fn ordinary_programs_are_still_recorded() {
    let mut e = engine();
    focus_program(&mut e, "kate");
    type_str(&mut e, "su3");
    named(&mut e, NamedKey::Enter);
    assert_eq!(committed(&mut e), [(vec!["你".to_string()], true)]);
}

#[test]
fn ghost_text_is_stripped_of_control_characters() {
    let mut e = engine();
    type_str(&mut e, "su3");
    let job = last_job(&mut e);
    let res = LlmResult {
        ghost: Some("天\0氣\n\t".into()),
        ..LlmResult::empty(&job)
    };
    assert!(e.apply_llm(res).is_some());
    let r = named(&mut e, NamedKey::Right);
    assert!(r.actions.contains(&Action::Commit("你天氣".into())));

    type_str(&mut e, "su3");
    let job = last_job(&mut e);
    let res = LlmResult {
        ghost: Some("\0\n".into()),
        ..LlmResult::empty(&job)
    };
    assert!(e.apply_llm(res).is_none());
}

#[test]
fn the_model_can_be_switched_on_after_start() {
    let off = EngineConfig {
        enable_llm: false,
        ..EngineConfig::default()
    };
    let mut e = engine_with(LEX, off);
    assert!(!e.llm_enabled());
    type_str(&mut e, "su3");
    assert!(!e.take_effects().iter().any(|f| matches!(f, Effect::Llm(_))));

    e.set_llm(true);
    assert!(e.llm_enabled());
    type_str(&mut e, "su3");
    assert!(e.take_effects().iter().any(|f| matches!(f, Effect::Llm(_))));
}

#[test]
fn a_joint_model_edit_is_not_undone_piece_by_piece() {
    let src = "上\tㄕㄤˋ\t100\n上千\tㄕㄤˋ ㄑㄧㄢ\t20\n千\tㄑㄧㄢ\t10\n簽名\tㄑㄧㄢ ㄇㄧㄥˊ\t30\n名\tㄇㄧㄥˊ\t30\n";
    let base = MemLexicon::from_tsv(src)
        .unwrap()
        .with_bigrams(HashMap::from([(("上千".into(), "名".into()), 3.0)]));
    let mut e = Engine::new(
        Box::new(Dachen),
        Arc::new(base),
        Arc::new(EnglishLexicon::default()),
        EngineConfig::default(),
    );
    focus(&mut e, 0);
    type_str(&mut e, "g;4fu0 au/6");
    assert_eq!(e.composition(CTX), "上千名");
    let job = last_job(&mut e);
    let best = job.candidates.iter().position(|c| c == "上簽名");
    assert!(best.is_some(), "{:?}", job.candidates);
    assert!(
        e.apply_llm(LlmResult {
            best,
            ..LlmResult::empty(&job)
        })
        .is_some()
    );
    assert_eq!(e.composition(CTX), "上簽名");
}

const LEX_TONES: &str = "可\tㄎㄜˇ\t1000\n殼\tㄎㄜˊ\t20\n咳\tㄎㄜˊ\t10\n了\tㄌㄜ˙\t100\n";

#[test]
fn llm_candidates_keep_the_typed_tone_of_single_characters() {
    let mut e = engine_with(LEX_TONES, EngineConfig::default());
    type_str(&mut e, "dk6xk7");
    let job = last_job(&mut e);
    assert_eq!(job.candidates[0], "殼了");
    assert!(
        job.candidates.iter().any(|c| c == "咳了"),
        "{:?}",
        job.candidates
    );
    assert!(
        !job.candidates.iter().any(|c| c.starts_with('可')),
        "{:?}",
        job.candidates
    );
}

const LEX_RETONED_WORD: &str =
    "企管科\tㄑㄧˋ ㄍㄨㄢˇ ㄎㄜ\t20000\n氣管\tㄑㄧˋ ㄍㄨㄢˇ\t50\n咳\tㄎㄜˊ\t50\n科\tㄎㄜ\t10\n";

#[test]
fn a_word_matched_with_a_wrong_tone_leaves_the_typed_tones_tied_for_the_model() {
    let mut e = engine_with(LEX_RETONED_WORD, EngineConfig::default());
    type_str(&mut e, "fu4ej03dk6");
    let job = last_job(&mut e);
    assert_eq!(job.candidates[0], "企管科");
    let i = job
        .candidates
        .iter()
        .position(|c| c == "氣管咳")
        .unwrap_or_else(|| panic!("{:?}", job.candidates));
    assert_eq!(job.costs[i], Some(0.0));
}

#[test]
fn llm_candidates_leave_out_the_syllable_being_typed() {
    let mut e = engine_with(LEX_TONES, EngineConfig::default());
    type_str(&mut e, "dk6xk");
    let job = last_job(&mut e);
    assert_eq!(e.composition(CTX), "殼xk");
    assert!(
        job.candidates.iter().all(|c| !c.contains("xk")),
        "{:?}",
        job.candidates
    );
    assert_eq!(job.candidates[0], "殼");
    assert!(
        job.candidates.iter().any(|c| c == "咳"),
        "{:?}",
        job.candidates
    );
}
