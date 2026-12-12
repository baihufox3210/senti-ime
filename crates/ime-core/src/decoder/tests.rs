use super::*;
use crate::lexicon::MemLexicon;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

fn zh_run(syls: &[&str]) -> Vec<Span> {
    syls.iter()
        .enumerate()
        .map(|(i, s)| Span {
            start: i,
            end: i + 1,
            kind: SpanKind::Zhuyin(Syllable::parse(s).unwrap()),
        })
        .collect()
}

fn lex(src: &str) -> MemLexicon {
    MemLexicon::from_tsv(src).unwrap()
}

fn texts(segs: &[Segment]) -> Vec<&str> {
    segs.iter().map(|s| s.text.as_str()).collect()
}

fn assert_covers(segs: &[Segment], n: usize) {
    let mut pos = 0;
    for s in segs {
        assert_eq!(s.raw.start, pos, "gap or overlap at {pos}");
        assert!(s.raw.end > s.raw.start, "empty segment at {}", s.raw.start);
        pos = s.raw.end;
    }
    assert_eq!(pos, n, "segments do not cover the input");
}

#[test]
fn bigrams_pick_the_word_that_usually_follows() {
    let base = lex("他\tㄊㄚ\t100\n再\tㄗㄞˋ\t60\n在\tㄗㄞˋ\t50\n");
    let spans = zh_run(&["ㄊㄚ", "ㄗㄞˋ"]);
    assert_eq!(texts(&decode(&spans, &base)), ["他", "再"]);
    let learned = base.with_bigrams(HashMap::from([(("他".into(), "在".into()), 1.0)]));
    let segs = decode(&spans, &learned);
    assert_eq!(texts(&segs), ["他", "在"]);
    assert_eq!(segs[1].alternatives[..2], ["在", "再"]);
}

struct Counting<'a> {
    inner: &'a MemLexicon,
    lookups: AtomicUsize,
    use_prefix: bool,
}

impl<'a> Counting<'a> {
    fn new(inner: &'a MemLexicon, use_prefix: bool) -> Self {
        Counting {
            inner,
            lookups: AtomicUsize::new(0),
            use_prefix,
        }
    }

    fn take(&self) -> usize {
        self.lookups.swap(0, Ordering::Relaxed)
    }
}

impl Lexicon for Counting<'_> {
    fn lookup(&self, syls: &[Syllable]) -> Vec<Entry> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        self.inner.lookup(syls)
    }

    fn max_word_len(&self) -> usize {
        self.inner.max_word_len()
    }

    fn has_prefix(&self, syls: &[Syllable]) -> bool {
        !self.use_prefix || self.inner.has_prefix(syls)
    }
}

#[test]
fn empty_input() {
    assert!(decode(&[], &MemLexicon::default()).is_empty());
}

#[test]
fn english_span_passes_through() {
    let spans = vec![Span {
        start: 0,
        end: 5,
        kind: SpanKind::English("hello".into()),
    }];
    let segs = decode(&spans, &MemLexicon::default());
    assert_eq!(segs.len(), 1);
    assert_eq!(segs[0].text, "hello");
    assert_eq!(segs[0].kind, SegKind::En);
    assert_eq!(segs[0].raw, 0..5);
    assert!(segs[0].syllables.is_empty());
    assert!(!segs[0].pending);
}

#[test]
fn longer_dictionary_word_beats_two_single_words() {
    let lex = lex("甲乙\tㄐㄧㄚˇ ㄧˇ\t100\n甲\tㄐㄧㄚˇ\t1\n乙\tㄧˇ\t1\n");
    let segs = decode(&zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]), &lex);
    assert_eq!(texts(&segs), vec!["甲乙"]);
    assert_eq!(segs[0].syllables.len(), 2);
    assert_covers(&segs, 2);
}

#[test]
fn unknown_syllables_fall_back_to_their_spelling() {
    let segs = decode(&zh_run(&["ㄍㄢˇ", "ㄐㄧㄚˇ"]), &MemLexicon::default());
    assert_eq!(texts(&segs), vec!["ㄍㄢˇ", "ㄐㄧㄚˇ"]);
    assert_eq!(segs[0].alternatives, vec!["ㄍㄢˇ"]);
    assert_covers(&segs, 2);
}

#[test]
fn pending_flag_reflects_last_syllable() {
    let lex = lex("感\tㄍㄢˇ\t1\n");
    let segs = decode(&zh_run(&["ㄍㄢ"]), &lex);
    assert_eq!(texts(&segs), vec!["感"]);
    assert!(segs[0].pending);

    let segs = decode(&zh_run(&["ㄍㄢˇ"]), &lex);
    assert!(!segs[0].pending);
}

#[test]
fn alternatives_are_ordered_by_cost() {
    let lex = lex("感\tㄍㄢˇ\t5\n敢\tㄍㄢˇ\t3\n");
    let segs = decode(&zh_run(&["ㄍㄢˇ"]), &lex);
    assert_eq!(segs[0].text, "感");
    assert_eq!(segs[0].alternatives, vec!["感", "敢"]);
}

#[test]
fn alternatives_are_capped_by_config() {
    let lex = lex("感\tㄍㄢˇ\t5\n敢\tㄍㄢˇ\t3\n");
    let cfg = DecodeConfig {
        max_alternatives: 1,
        ..Default::default()
    };
    let segs = decode_with(&zh_run(&["ㄍㄢˇ"]), &lex, &cfg);
    assert_eq!(segs[0].text, "感");
    assert_eq!(segs[0].alternatives, vec!["感"]);

    let cfg = DecodeConfig {
        max_alternatives: 0,
        ..Default::default()
    };
    let segs = decode_with(&zh_run(&["ㄍㄢˇ"]), &lex, &cfg);
    assert_eq!(segs[0].text, "感");
    assert!(segs[0].alternatives.is_empty());
}

#[test]
fn mixed_spans_form_separate_segments() {
    let spans = vec![
        Span {
            start: 0,
            end: 1,
            kind: SpanKind::Zhuyin(Syllable::parse("ㄍㄢˇ").unwrap()),
        },
        Span {
            start: 1,
            end: 6,
            kind: SpanKind::English("hello".into()),
        },
        Span {
            start: 6,
            end: 7,
            kind: SpanKind::Zhuyin(Syllable::parse("ㄐㄧㄚˇ").unwrap()),
        },
    ];
    let segs = decode(&spans, &MemLexicon::default());
    let kinds: Vec<SegKind> = segs.iter().map(|s| s.kind).collect();
    assert_eq!(kinds, vec![SegKind::Zh, SegKind::En, SegKind::Zh]);
    assert_eq!(texts(&segs), vec!["ㄍㄢˇ", "hello", "ㄐㄧㄚˇ"]);
    assert_covers(&segs, 7);
}

#[test]
fn unknown_syllable_cost_is_configurable() {
    let lex = lex("甲乙\tㄐㄧㄚˇ ㄧˇ\t1\n丙\tㄅㄧㄥˇ\t1\n");
    let cheap = DecodeConfig {
        unknown_syllable_cost: 0.0,
        ..Default::default()
    };
    let segs = decode_with(&zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]), &lex, &cheap);
    assert_eq!(texts(&segs), vec!["ㄐㄧㄚˇ", "ㄧˇ"]);

    let segs = decode(&zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]), &lex);
    assert_eq!(texts(&segs), vec!["甲乙"]);
}

#[test]
fn segment_penalty_favors_longer_words() {
    let lex = lex("甲乙\tㄐㄧㄚˇ ㄧˇ\t1\n甲\tㄐㄧㄚˇ\t10\n乙\tㄧˇ\t10\n");
    let spans = zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]);
    assert_eq!(texts(&decode(&spans, &lex)), vec!["甲", "乙"]);

    let cfg = DecodeConfig {
        segment_penalty: 2.0,
        ..Default::default()
    };
    assert_eq!(texts(&decode_with(&spans, &lex, &cfg)), vec!["甲乙"]);
}

#[test]
fn ties_prefer_fewer_segments() {
    let lex = lex("甲乙\tㄐㄧㄚˇ ㄧˇ\t1\n");
    let cfg = DecodeConfig {
        unknown_syllable_cost: 0.0,
        ..Default::default()
    };
    let segs = decode_with(&zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]), &lex, &cfg);
    assert_eq!(texts(&segs), vec!["甲乙"]);
}

#[test]
fn prefix_check_skips_lookups_without_changing_result() {
    let lex = lex("甲乙丙丁\tㄐㄧㄚˇ ㄧˇ ㄅㄧㄥˇ ㄉㄧㄥˉ\t1\n");
    let spans = zh_run(&["ㄍㄢˇ"; 6]);

    let without = Counting::new(&lex, false);
    let a = decode(&spans, &without);
    let with = Counting::new(&lex, true);
    let b = decode(&spans, &with);

    assert_eq!(a, b);
    let (n_without, n_with) = (without.take(), with.take());
    assert!(n_with < n_without, "{n_with} vs {n_without}");
}

fn counting_lex() -> MemLexicon {
    lex("一\tㄧˉ\t5\n二\tㄦˋ\t5\n三\tㄙㄢˉ\t5\n一二\tㄧˉ ㄦˋ\t3\n二三\tㄦˋ ㄙㄢˉ\t3\n")
}

#[test]
fn incremental_decode_matches_fresh_and_reuses_prefix() {
    let lex = counting_lex();
    let counting = Counting::new(&lex, true);
    let a = zh_run(&["ㄧˉ", "ㄦˋ", "ㄙㄢˉ", "ㄧˉ", "ㄦˋ"]);
    let b = zh_run(&["ㄧˉ", "ㄦˋ", "ㄙㄢˉ", "ㄧˉ", "ㄦˋ", "ㄙㄢˉ"]);

    let mut dec = Decoder::default();
    dec.decode(&a, &counting, &[]);
    counting.take();

    let incremental = dec.decode(&b, &counting, &[]);
    let n_incremental = counting.take();
    let fresh = Decoder::default().decode(&b, &counting, &[]);
    let n_fresh = counting.take();

    assert_eq!(incremental, fresh);
    assert!(n_incremental < n_fresh, "{n_incremental} vs {n_fresh}");
}

#[test]
fn identical_input_needs_no_lookups() {
    let lex = counting_lex();
    let counting = Counting::new(&lex, true);
    let spans = zh_run(&["ㄧˉ", "ㄦˋ", "ㄙㄢˉ"]);

    let mut dec = Decoder::default();
    let first = dec.decode(&spans, &counting, &[]);
    counting.take();
    let again = dec.decode(&spans, &counting, &[]);

    assert_eq!(first, again);
    assert_eq!(counting.take(), 0);
}

#[test]
fn edit_in_the_middle_matches_fresh() {
    let lex = counting_lex();
    let mut dec = Decoder::default();
    dec.decode(&zh_run(&["ㄧˉ", "ㄦˋ", "ㄙㄢˉ", "ㄧˉ"]), &lex, &[]);

    let changed = zh_run(&["ㄧˉ", "ㄙㄢˉ", "ㄙㄢˉ", "ㄧˉ"]);
    let incremental = dec.decode(&changed, &lex, &[]);
    assert_eq!(incremental, decode(&changed, &lex));
}

#[test]
fn set_config_invalidates_cache() {
    let lex = lex("感\tㄍㄢˇ\t5\n敢\tㄍㄢˇ\t3\n");
    let spans = zh_run(&["ㄍㄢˇ"]);
    let mut dec = Decoder::default();
    assert_eq!(dec.decode(&spans, &lex, &[])[0].alternatives.len(), 2);

    dec.set_config(DecodeConfig {
        max_alternatives: 1,
        ..Default::default()
    });
    assert_eq!(dec.decode(&spans, &lex, &[])[0].alternatives, vec!["感"]);
}

#[test]
fn locked_segment_keeps_user_choice() {
    let lex = lex("感\tㄍㄢˇ\t5\n敢\tㄍㄢˇ\t3\n");
    let spans = zh_run(&["ㄍㄢˇ", "ㄍㄢˇ"]);
    let locks = [Lock {
        raw: 1..2,
        text: "敢".into(),
    }];
    let segs = Decoder::default().decode(&spans, &lex, &locks);
    assert_eq!(texts(&segs), vec!["感", "敢"]);
    let locked: Vec<bool> = segs.iter().map(|s| s.locked).collect();
    assert_eq!(locked, vec![false, true]);
    assert_covers(&segs, 2);
}

#[test]
fn lock_blocks_words_that_would_cross_it() {
    let lex = lex("甲乙\tㄐㄧㄚˇ ㄧˇ\t100\n甲\tㄐㄧㄚˇ\t1\n乙\tㄧˇ\t1\n");
    let locks = [Lock {
        raw: 0..1,
        text: "丁".into(),
    }];
    let segs = Decoder::default().decode(&zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]), &lex, &locks);
    assert_eq!(texts(&segs), vec!["丁", "乙"]);
}

#[test]
fn lock_can_span_more_than_max_word_len() {
    let locks = [Lock {
        raw: 0..3,
        text: "一二三".into(),
    }];
    let spans = zh_run(&["ㄧˉ", "ㄦˋ", "ㄙㄢˉ"]);
    let segs = Decoder::default().decode(&spans, &MemLexicon::default(), &locks);
    assert_eq!(texts(&segs), vec!["一二三"]);
    assert_eq!(segs[0].syllables.len(), 3);
    assert!(segs[0].locked);
}

#[test]
fn misaligned_and_overlapping_locks_are_ignored() {
    let lex = lex("感\tㄍㄢˇ\t5\n");
    let spans = zh_run(&["ㄍㄢˇ", "ㄍㄢˇ"]);

    let misaligned = [Lock {
        raw: 0..5,
        text: "X".into(),
    }];
    let segs = Decoder::default().decode(&spans, &lex, &misaligned);
    assert_eq!(texts(&segs), vec!["感", "感"]);

    let overlapping = [
        Lock {
            raw: 0..2,
            text: "AB".into(),
        },
        Lock {
            raw: 1..2,
            text: "X".into(),
        },
    ];
    let segs = Decoder::default().decode(&spans, &lex, &overlapping);
    assert_eq!(texts(&segs), vec!["AB"]);
}

#[test]
fn changing_locks_invalidates_cache() {
    let lex = lex("感\tㄍㄢˇ\t5\n敢\tㄍㄢˇ\t3\n");
    let spans = zh_run(&["ㄍㄢˇ", "ㄍㄢˇ"]);
    let mut dec = Decoder::default();
    assert_eq!(texts(&dec.decode(&spans, &lex, &[])), vec!["感", "感"]);

    let locks = [Lock {
        raw: 1..2,
        text: "敢".into(),
    }];
    assert_eq!(texts(&dec.decode(&spans, &lex, &locks)), vec!["感", "敢"]);
}

#[test]
fn candidates_at_lists_longer_words_first() {
    let lex = lex("甲乙\tㄐㄧㄚˇ ㄧˇ\t3\n甲\tㄐㄧㄚˇ\t5\n假\tㄐㄧㄚˇ\t2\n");
    let spans = zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]);
    let cands = Decoder::default().candidates_at(&spans, &lex, 0);

    let got: Vec<(&str, usize, Range<usize>)> = cands
        .iter()
        .map(|c| (c.text.as_str(), c.syllables, c.raw.clone()))
        .collect();
    assert_eq!(
        got,
        vec![("甲乙", 2, 0..2), ("甲", 1, 0..1), ("假", 1, 0..1)]
    );
}

#[test]
fn rare_homophones_beyond_the_top_nine_are_still_candidates() {
    let mut src = String::new();
    for c in ["儀", "姨", "怡", "疑", "移", "宜", "遺", "咦", "一"] {
        src += &format!("{c}\tㄧˊ\t100\n");
    }
    src += "誼\tㄧˊ\t0.5\n";
    let lex = lex(&src);
    let spans = zh_run(&["ㄧˊ"]);
    let dec = Decoder::default();

    let at: Vec<String> = dec
        .candidates_at(&spans, &lex, 0)
        .into_iter()
        .map(|c| c.text)
        .collect();
    assert!(at.contains(&"誼".to_string()), "{at:?}");

    let ending: Vec<String> = dec
        .candidates_ending_at(&spans, &lex, 1)
        .into_iter()
        .map(|c| c.text)
        .collect();
    assert!(ending.contains(&"誼".to_string()), "{ending:?}");
    assert_eq!(ending.len(), 10);
}

#[test]
fn candidates_at_falls_back_and_rejects_non_zhuyin_positions() {
    let lex = lex("甲\tㄐㄧㄚˇ\t1\n");
    let mut spans = zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]);
    spans.push(Span {
        start: 2,
        end: 7,
        kind: SpanKind::English("hello".into()),
    });
    let dec = Decoder::default();

    let cands = dec.candidates_at(&spans, &lex, 1);
    assert_eq!(cands.len(), 1);
    assert_eq!(cands[0].text, "ㄧˇ");

    assert!(dec.candidates_at(&spans, &lex, 2).is_empty());
    assert!(dec.candidates_at(&spans, &lex, 99).is_empty());
}
fn sentence(segs: &[Segment]) -> String {
    segs.iter().map(|s| s.text.as_str()).collect()
}

const SPLIT: &str = "你\tㄋㄧˇ\t10\n妳\tㄋㄧˇ\t5\n好\tㄏㄠˇ\t10\n郝\tㄏㄠˇ\t1\n";

#[test]
fn nbest_enumerates_multi_word_edits_in_cost_order() {
    let lex = lex(SPLIT);
    let spans = zh_run(&["ㄋㄧˇ", "ㄏㄠˇ"]);
    let got: Vec<String> = Decoder::default()
        .nbest(&spans, &lex, &[], 10)
        .iter()
        .map(|s| sentence(s))
        .collect();
    assert_eq!(got, ["你好", "妳好", "你郝", "妳郝"]);
}

#[test]
fn nbest_first_matches_decode_and_respects_k() {
    let lex = lex(SPLIT);
    let spans = zh_run(&["ㄋㄧˇ", "ㄏㄠˇ"]);
    let best = Decoder::default().nbest(&spans, &lex, &[], 2);
    assert_eq!(best.len(), 2);
    assert_eq!(sentence(&best[0]), sentence(&decode(&spans, &lex)));
    assert!(Decoder::default().nbest(&spans, &lex, &[], 0).is_empty());
}

#[test]
fn nbest_dedups_same_text_from_different_segmentations() {
    let lex = lex("天氣\tㄊㄧㄢ ㄑㄧˋ\t50\n天\tㄊㄧㄢ\t10\n氣\tㄑㄧˋ\t10\n");
    let spans = zh_run(&["ㄊㄧㄢˉ", "ㄑㄧˋ"]);
    let all = Decoder::default().nbest(&spans, &lex, &[], 10);
    assert_eq!(all.len(), 1);
    assert_eq!(texts(&all[0]), ["天氣"]);
}

#[test]
fn nbest_keeps_locked_segments() {
    let lex = lex(SPLIT);
    let spans = zh_run(&["ㄋㄧˇ", "ㄏㄠˇ"]);
    let locks = [Lock {
        raw: 0..1,
        text: "妳".into(),
    }];
    let all = Decoder::default().nbest(&spans, &lex, &locks, 10);
    let got: Vec<String> = all.iter().map(|s| sentence(s)).collect();
    assert_eq!(got, ["妳好", "妳郝"]);
    assert!(all.iter().all(|s| s[0].locked));
}

#[test]
fn nbest_combines_runs_around_english() {
    let lex = lex(SPLIT);
    let mut spans = zh_run(&["ㄋㄧˇ"]);
    spans.push(Span {
        start: 1,
        end: 3,
        kind: SpanKind::English("hi".into()),
    });
    spans.push(Span {
        start: 3,
        end: 4,
        kind: SpanKind::Zhuyin(Syllable::parse("ㄏㄠˇ").unwrap()),
    });
    let got: Vec<String> = Decoder::default()
        .nbest(&spans, &lex, &[], 3)
        .iter()
        .map(|s| sentence(s))
        .collect();
    assert_eq!(got, ["你hi好", "妳hi好", "你hi郝"]);
}

#[test]
fn candidates_ending_at_lists_words_that_end_there() {
    let lex = lex("天氣\tㄊㄧㄢ ㄑㄧˋ\t50\n天\tㄊㄧㄢ\t10\n氣\tㄑㄧˋ\t10\n器\tㄑㄧˋ\t5\n");
    let spans = zh_run(&["ㄊㄧㄢˉ", "ㄑㄧˋ"]);
    let d = Decoder::default();
    let end: Vec<(String, Range<usize>)> = d
        .candidates_ending_at(&spans, &lex, 2)
        .into_iter()
        .map(|c| (c.text, c.raw))
        .collect();
    assert_eq!(
        end,
        [
            ("天氣".to_string(), 0..2),
            ("氣".to_string(), 1..2),
            ("器".to_string(), 1..2)
        ]
    );
    let first: Vec<String> = d
        .candidates_ending_at(&spans, &lex, 1)
        .into_iter()
        .map(|c| c.text)
        .collect();
    assert_eq!(first, ["天"]);
    assert!(d.candidates_ending_at(&spans, &lex, 5).is_empty());
}

fn paired(pairs: &[(&str, &str, f32)]) -> MemLexicon {
    lex("一\tㄧ\t100\n衣\tㄧ\t50\n二\tㄦˋ\t100\n貳\tㄦˋ\t50\n").with_bigrams(
        pairs
            .iter()
            .map(|&(a, b, w)| ((a.to_string(), b.to_string()), w))
            .collect(),
    )
}

#[test]
fn bigram_from_a_runner_up_word_can_win() {
    let lex = paired(&[("衣", "貳", 3.0)]);
    let spans = zh_run(&["ㄧ", "ㄦˋ"]);
    assert_eq!(texts(&decode(&spans, &lex)), ["衣", "貳"]);
}

#[test]
fn nbest_costs_include_bigrams_and_agree_with_decode() {
    let lex = paired(&[("衣", "貳", 3.0), ("一", "貳", 0.5)]);
    let spans = zh_run(&["ㄧ", "ㄦˋ"]);
    let dec = Decoder::default();
    let all = dec.nbest_scored(&spans, &lex, &[], 4);
    assert_eq!(sentence(&all[0].1), sentence(&decode(&spans, &lex)));
    for (cost, segs) in &all {
        let want = dec.path_cost(segs, &lex, Before::Nothing, None).unwrap();
        assert!(
            (cost - want).abs() < 1e-4,
            "{} {cost} {want}",
            sentence(segs)
        );
    }
    assert!(all.windows(2).all(|w| w[0].0 <= w[1].0 + 1e-6));
}

#[test]
fn words_around_a_window_change_its_ranking() {
    let lex = paired(&[("貳", "衣", 3.0), ("衣", "一", 3.0)]);
    let spans = zh_run(&["ㄧ"]);
    let dec = Decoder::default();
    let top = |before, next| sentence(&dec.nbest_between(&spans, &lex, &[], 1, before, next)[0].1);
    assert_eq!(top(Before::Nothing, None), "一");
    assert_eq!(top(Before::Word("貳"), None), "衣");
    assert_eq!(top(Before::Nothing, Some("一")), "衣");
}

#[test]
fn sentence_boundaries_pick_the_word_that_starts_or_ends_a_sentence() {
    let base = lex(
        "再\tㄗㄞˋ\t50\n在\tㄗㄞˋ\t60\n說\tㄕㄨㄛ\t100\n好\tㄏㄠˇ\t100\n的\tㄉㄜ˙\t50\n得\tㄉㄜ˙\t60\n",
    );
    let start = zh_run(&["ㄗㄞˋ", "ㄕㄨㄛ"]);
    let end = zh_run(&["ㄏㄠˇ", "ㄉㄜ˙"]);
    assert_eq!(texts(&decode(&start, &base)), ["在", "說"]);
    assert_eq!(texts(&decode(&end, &base)), ["好", "得"]);
    let bounded = base
        .with_corpus_bigrams_tsv("。\t再\t1.0\n的\t。\t1.0\n")
        .unwrap();
    assert_eq!(texts(&decode(&start, &bounded)), ["再", "說"]);
    assert_eq!(texts(&decode(&end, &bounded)), ["好", "的"]);
    let d = Decoder::default();
    let best = d.nbest_scored(&end, &bounded, &[], 1);
    assert_eq!(texts(&best[0].1), ["好", "的"]);
}
