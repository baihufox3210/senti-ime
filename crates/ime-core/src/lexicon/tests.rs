use super::*;

fn syl(s: &str) -> Syllable {
    Syllable::parse(s).unwrap()
}

fn syls(s: &str) -> Vec<Syllable> {
    s.split_whitespace().map(syl).collect()
}

fn texts(v: &[Entry]) -> Vec<&str> {
    v.iter().map(|e| e.text.as_str()).collect()
}

#[test]
fn completions_extend_the_typed_syllables_and_report_their_share() {
    let lex = MemLexicon::from_tsv(
        "謝\tㄒㄧㄝˋ\t100\n謝謝\tㄒㄧㄝˋ ㄒㄧㄝˋ\t300\n謝意\tㄒㄧㄝˋ ㄧˋ\t100\n謝謝你\tㄒㄧㄝˋ ㄒㄧㄝˋ ㄋㄧˇ\t0.001\n",
    )
    .unwrap();
    let typed = syls("ㄒㄧㄝˋ");
    let got = lex.completions(&typed, "", 5);
    assert_eq!(got[0].text, "謝謝");
    assert_eq!(got[0].extra, 1);
    assert!((got[0].conf - 0.6).abs() < 0.01, "{}", got[0].conf);
    assert_eq!(got[1].text, "謝意");
    assert!(lex.completions(&syls("ㄧˋ"), "", 5).is_empty());
    assert!(lex.completions(&[], "", 5).is_empty());
}

#[test]
fn has_prefix_matches_word_starts() {
    let lex = MemLexicon::from_tsv("甲乙丙\tㄐㄧㄚˇ ㄧˇ ㄅㄧㄥˇ\t1\n").unwrap();
    assert!(lex.has_prefix(&syls("ㄐㄧㄚˇ")));
    assert!(lex.has_prefix(&syls("ㄐㄧㄚˇ ㄧˇ")));
    assert!(lex.has_prefix(&syls("ㄐㄧㄚˇ ㄧˇ ㄅㄧㄥˇ")));
    assert!(!lex.has_prefix(&syls("ㄧˇ")));
    assert!(!lex.has_prefix(&syls("ㄐㄧㄚˇ ㄧˇ ㄅㄧㄥˇ ㄅㄧㄥˇ")));
    assert!(lex.has_prefix(&[syl("ㄐㄧㄚˇ"), syl("ㄧ")]));
    assert!(!MemLexicon::default().has_prefix(&syls("ㄐㄧㄚˇ")));
}

#[test]
fn entries_without_tone_mark_are_first_tone() {
    let lex = MemLexicon::from_tsv("天\tㄊㄧㄢ\t1\n").unwrap();
    assert_eq!(texts(&lex.lookup(&syls("ㄊㄧㄢˉ"))), vec!["天"]);
    assert_eq!(texts(&lex.lookup(&syls("ㄊㄧㄢ"))), vec!["天"]);
    let exact = lex.lookup(&syls("ㄊㄧㄢˉ"))[0].cost;
    let other = lex.lookup(&syls("ㄊㄧㄢˊ"));
    assert_eq!(texts(&other), vec!["天"]);
    assert!((other[0].cost - exact - LONE_TONE_PENALTY).abs() < 1e-4);
}

#[test]
fn other_tones_rank_after_the_typed_tone() {
    let lex = MemLexicon::from_tsv("打\tㄉㄚˇ\t20\n大\tㄉㄚˋ\t100\n").unwrap();
    assert_eq!(texts(&lex.lookup(&syls("ㄉㄚˇ"))), vec!["打", "大"]);
    assert_eq!(texts(&lex.lookup(&syls("ㄉㄚˋ"))), vec!["大", "打"]);
}

#[test]
fn other_tones_fill_in_when_the_typed_tone_has_no_entry() {
    let lex = MemLexicon::from_tsv("誒\tㄝˋ\t9\n一個\tㄧ ㄍㄜ˙\t500\n各\tㄍㄜˋ\t50\n").unwrap();
    assert_eq!(texts(&lex.lookup(&syls("ㄝ"))), vec!["誒"]);
    assert_eq!(texts(&lex.lookup(&syls("ㄧ ㄍㄜˋ"))), vec!["一個"]);
    assert!(lex.has_prefix(&syls("ㄧ ㄍㄜˋ")));
}

#[test]
fn empty_lexicon() {
    let lex = MemLexicon::default();
    assert!(lex.is_empty());
    assert_eq!(lex.len(), 0);
    assert!(lex.lookup(&syls("ㄍㄢˇ")).is_empty());
    assert_eq!(lex.max_word_len(), 1);
}

#[test]
fn skips_comments_blanks_and_crlf() {
    let lex = MemLexicon::from_tsv("# 註解\r\n\r\n甲\tㄐㄧㄚˇ\t2\r\n").unwrap();
    assert_eq!(lex.len(), 1);
    assert_eq!(texts(&lex.lookup(&syls("ㄐㄧㄚˇ"))), vec!["甲"]);
}

#[test]
fn max_word_len_is_longest_word_in_syllables() {
    let lex =
        MemLexicon::from_tsv("一\tㄧ\t1\n甲乙丙\tㄐㄧㄚˇ ㄧˇ ㄅㄧㄥˇ\t1\n甲乙\tㄐㄧㄚˇ ㄧˇ\t1\n")
            .unwrap();
    assert_eq!(lex.max_word_len(), 3);
}

#[test]
fn duplicate_rows_sum_frequency() {
    let lex = MemLexicon::from_tsv("甲\tㄐㄧㄚˇ\t1\n甲\tㄐㄧㄚˇ\t1\n乙\tㄐㄧㄚˇ\t1\n").unwrap();
    assert_eq!(lex.len(), 2);
    let out = lex.lookup(&syls("ㄐㄧㄚˇ"));
    assert_eq!(texts(&out), vec!["甲", "乙"]);
    assert!((out[0].cost - (3.0f32 / 2.0).ln()).abs() < 1e-5);
    assert!((out[1].cost - 3.0f32.ln()).abs() < 1e-5);
}

#[test]
fn exact_tone_lookup_has_no_penalty() {
    let lex = MemLexicon::from_tsv("感\tㄍㄢˇ\t1\n").unwrap();
    let out = lex.lookup(&syls("ㄍㄢˇ"));
    assert_eq!(texts(&out), vec!["感"]);
    assert!(out[0].cost.abs() < 1e-6);
}

#[test]
fn pending_lookup_dedups_non_adjacent_duplicates() {
    let lex = MemLexicon::from_tsv("感\tㄍㄢˋ\t20\n敢\tㄍㄢˇ\t8\n感\tㄍㄢ\t1\n").unwrap();
    let out = lex.lookup(&[syl("ㄍㄢ")]);
    assert_eq!(texts(&out), vec!["感", "敢"]);
    assert!((out[0].cost - ((29.0f32 / 20.0).ln() + PENDING_PENALTY)).abs() < 1e-5);
}

#[test]
fn boost_reorders_candidates() {
    let mut lex = MemLexicon::from_tsv("甲\tㄐㄧㄚˇ\t2\n乙\tㄐㄧㄚˇ\t1\n").unwrap();
    assert_eq!(texts(&lex.lookup(&syls("ㄐㄧㄚˇ"))), vec!["甲", "乙"]);
    lex.set_boost(HashMap::from([("乙".to_string(), 1.0)]));
    assert_eq!(texts(&lex.lookup(&syls("ㄐㄧㄚˇ"))), vec!["乙", "甲"]);
}

#[test]
fn lookup_edge_cases() {
    let lex = MemLexicon::from_tsv("感\tㄍㄢˇ\t1\n").unwrap();
    assert!(lex.lookup(&[]).is_empty());
    assert!(lex.lookup(&syls("ㄅㄨˋ")).is_empty());
}

#[test]
fn rejects_bad_rows_with_line_number() {
    let cases: [(&str, &str); 11] = [
        ("詞", "缺少注音欄"),
        ("\tㄍㄢˇ\t1", "詞不可為空"),
        ("詞\tㄍx", "注音音節無效"),
        ("詞\t\t1", "注音音節無效"),
        ("詞\tㄍㄢˇ\t0", FREQ_ERR),
        ("詞\tㄍㄢˇ\t-1", FREQ_ERR),
        ("詞\tㄍㄢˇ\tnan", FREQ_ERR),
        ("詞\tㄍㄢˇ\tinf", FREQ_ERR),
        ("詞\tㄍㄢˇ\tabc", FREQ_ERR),
        ("詞\tㄍㄢˇ\t1\textra", "欄位過多"),
        ("詞\tㄍㄢˇ\t1\t\t", "欄位過多"),
    ];
    for (row, reason) in cases {
        let src = format!("# 註解\n\n{row}\n");
        let err = MemLexicon::from_tsv(&src).unwrap_err();
        assert_eq!(err, LexiconError { line: 3, reason }, "row {row:?}");
    }
}

#[test]
fn error_message_includes_line() {
    let err = MemLexicon::from_tsv("甲\tㄐㄧㄚˇ\t0\n").unwrap_err();
    assert_eq!(err.to_string(), format!("字典第 1 行：{FREQ_ERR}"));
}

#[test]
fn english_list_is_case_insensitive_and_keeps_max_freq() {
    let lex = EnglishLexicon::from_list("Hello\t5\nhello\t3\n# c\nworld\n").unwrap();
    assert!(lex.contains("HELLO"));
    assert!(lex.contains("world"));
    assert!(!lex.contains("nope"));
    assert_eq!(lex.words["hello"], 5.0);
}

#[test]
fn english_list_rejects_bad_rows() {
    assert_eq!(
        EnglishLexicon::from_list("\t1").unwrap_err(),
        LexiconError {
            line: 1,
            reason: "詞不可為空"
        }
    );
    assert_eq!(
        EnglishLexicon::from_list("word\t0").unwrap_err(),
        LexiconError {
            line: 1,
            reason: FREQ_ERR
        }
    );
    assert!(EnglishLexicon::from_list("word\t1\textra").is_err());
}

#[test]
fn english_add_trims_and_keeps_existing_frequency() {
    let mut lex = EnglishLexicon::from_list("rust\t9\n").unwrap();
    lex.add("  Rust  ");
    assert_eq!(lex.words["rust"], 9.0);
    lex.add("Tokio");
    assert!(lex.contains("tokio"));
    lex.add("   ");
    assert_eq!(lex.words.len(), 2);
}

#[test]
fn small_lists_treat_every_word_as_common() {
    let lex = EnglishLexicon::from_list("rare\t1\nfrequent\t99\n").unwrap();
    assert!(lex.is_common("rare") && lex.is_common("frequent"));
    assert!(!lex.is_common("missing"));
}

#[test]
fn only_the_top_ranked_words_are_common() {
    let src: String = (0..COMMON_RANK + 10)
        .map(|i| format!("w{i}\t{}\n", COMMON_RANK + 10 - i))
        .collect();
    let lex = EnglishLexicon::from_list(&src).unwrap();
    assert!(lex.is_common("w0"));
    assert!(lex.is_common(&format!("w{}", COMMON_RANK - 1)));
    assert!(!lex.is_common(&format!("w{}", COMMON_RANK)));
}

fn english() -> EnglishLexicon {
    EnglishLexicon::from_list(
        "the\t100\nthen\t40\nthey\t60\ntea\t5\nhello\t30\nhelp\t50\nhell\t10\nhe\t80\ndon't\t20\n",
    )
    .unwrap()
}

#[test]
fn completions_are_ranked_by_frequency_and_exclude_the_prefix() {
    let lex = english();
    assert_eq!(lex.completions("hel", 9), ["help", "hello", "hell"]);
    assert_eq!(lex.completions("He", 2), ["help", "hello"]);
    assert_eq!(lex.completions("the", 9), ["they", "then"]);
    assert!(lex.completions("xyz", 9).is_empty());
    assert!(lex.completions("", 9).is_empty());
}

#[test]
fn corrections_cover_single_edits() {
    let lex = english();
    assert_eq!(lex.corrections("teh", 9), ["the", "tea"]);
    assert_eq!(lex.corrections("thew", 9), ["the", "they", "then"]);
    assert_eq!(lex.corrections("dont", 9), ["don't"]);
    assert!(lex.corrections("the", 9).iter().all(|w| w != "the"));
}

#[test]
fn common_syllables_need_a_frequent_single_character() {
    let lex = MemLexicon::from_tsv("音\tㄧㄣ\t300\n塞\tㄙㄟ\t1\n因為\tㄧㄣ ㄨㄟˋ\t500\n").unwrap();
    assert!(lex.is_common_syllable(&syl("ㄧㄣˉ")));
    assert!(!lex.is_common_syllable(&syl("ㄙㄟˉ")));
    assert!(!lex.is_common_syllable(&syl("ㄨㄟˋ")));
}

#[test]
fn tolerances_do_not_stack_within_a_word() {
    let lex = MemLexicon::from_tsv("偏離\tㄆㄧㄢ ㄌㄧˊ\t10\n天氣\tㄊㄧㄢ ㄑㄧˋ\t10\n").unwrap();
    assert_eq!(texts(&lex.lookup(&syls("ㄆㄧㄢ ㄌㄧˇ"))), vec!["偏離"]);
    assert!(lex.lookup(&syls("ㄆㄧㄢˋ ㄌㄧˇ")).is_empty());
    assert!(lex.lookup(&syls("ㄆㄧㄢ ㄋㄧˊ")).is_empty());
    assert_eq!(texts(&lex.lookup(&syls("ㄊㄧㄢˋ ㄑㄧˋ"))), vec!["天氣"]);
    assert!(lex.lookup(&syls("ㄊㄧㄢˋ ㄑㄧˇ")).is_empty());
}

#[test]
fn exact_tones_turn_off_wrong_tone_matching() {
    let base = MemLexicon::from_tsv("你\tㄋㄧˇ\t900\n").unwrap();
    assert_eq!(texts(&base.lookup(&syls("ㄋㄧˊ"))), vec!["你"]);
    let tones = base.with_exact_tones(true);
    assert!(tones.lookup(&syls("ㄋㄧˊ")).is_empty());
    assert_eq!(texts(&tones.lookup(&syls("ㄋㄧˇ"))), vec!["你"]);
}

#[test]
fn tied_homophones_rank_by_how_many_words_use_them() {
    let lex = MemLexicon::from_tsv(
        "再\tㄗㄞˋ\t100\n在\tㄗㄞˋ\t100\n現在\tㄒㄧㄢˋ ㄗㄞˋ\t800\n存在\tㄘㄨㄣˊ ㄗㄞˋ\t500\n再見\tㄗㄞˋ ㄐㄧㄢˋ\t200\n",
    )
    .unwrap();
    assert_eq!(texts(&lex.lookup(&syls("ㄗㄞˋ")))[..2], ["在", "再"]);
}

#[test]
fn clearly_more_frequent_homophones_are_not_overturned_by_word_counts() {
    let lex = MemLexicon::from_tsv(
        "睡\tㄕㄨㄟˋ\t900\n稅\tㄕㄨㄟˋ\t300\n稅金\tㄕㄨㄟˋ ㄐㄧㄣ\t800\n稅務\tㄕㄨㄟˋ ㄨˋ\t800\n",
    )
    .unwrap();
    assert_eq!(texts(&lex.lookup(&syls("ㄕㄨㄟˋ")))[0], "睡");
}

#[test]
fn corpus_bigrams_add_to_user_bigrams_and_survive_user_refresh() {
    let base = MemLexicon::from_tsv("他\tㄊㄚ\t10\n在\tㄗㄞˋ\t10\n").unwrap();
    let lex = base
        .with_corpus_bigrams_tsv("# c\n他\t在\t0.5\n")
        .unwrap()
        .with_bigrams(HashMap::from([(("他".into(), "在".into()), 1.5)]));
    assert!((lex.bigram("他", "在") - 2.0).abs() < 1e-6);
    assert_eq!(lex.bigram("在", "他"), 0.0);
    assert!(base.with_corpus_bigrams_tsv("他\t在\n").is_err());
}

#[test]
fn bigrams_are_looked_up_by_previous_and_next_word() {
    let base = MemLexicon::from_tsv("在\tㄗㄞˋ\t1\n").unwrap();
    let lex = base.with_bigrams(HashMap::from([(("他".into(), "在".into()), 1.5)]));
    assert_eq!(lex.bigram("他", "在"), 1.5);
    assert_eq!(lex.bigram("在", "他"), 0.0);
    assert_eq!(base.bigram("他", "在"), 0.0);
    assert!(Arc::ptr_eq(&base.index, &lex.index));
}

#[test]
fn learned_words_come_first_for_their_reading() {
    let base =
        MemLexicon::from_tsv("王曉明\tㄨㄤˊ ㄒㄧㄠˇ ㄇㄧㄥˊ\t900\n王\tㄨㄤˊ\t500\n").unwrap();
    let words = vec![
        ("ㄨㄤˊ ㄒㄧㄠˇ ㄇㄧㄥˊ".to_string(), "王小明".to_string(), 1),
        (
            "ㄨㄤˊ ㄉㄚˋ ㄇㄧㄥˊ ㄖㄣˊ".to_string(),
            "王大明人".to_string(),
            1,
        ),
        ("壞掉".to_string(), "x".to_string(), 1),
    ];
    let lex = base.with_user_words(&words);
    assert_eq!(
        texts(&lex.lookup(&syls("ㄨㄤˊ ㄒㄧㄠˇ ㄇㄧㄥˊ"))),
        vec!["王小明", "王曉明"]
    );
    assert_eq!(
        texts(&lex.lookup(&syls("ㄨㄤˊ ㄉㄚˋ ㄇㄧㄥˊ ㄖㄣˊ"))),
        vec!["王大明人"]
    );
    assert!(lex.has_prefix(&syls("ㄨㄤˊ ㄉㄚˋ")));
    assert_eq!(lex.max_word_len(), 4);
    assert_eq!(
        texts(&base.lookup(&syls("ㄨㄤˊ ㄒㄧㄠˇ ㄇㄧㄥˊ"))),
        vec!["王曉明"]
    );
    assert!(Arc::ptr_eq(&base.index, &lex.index));
}

#[test]
fn word_readings_keep_the_reading_of_each_word() {
    let lex = MemLexicon::from_tsv(
        "行\tㄒㄧㄥˊ\t90\n行\tㄏㄤˊ\t10\n銀行\tㄧㄣˊ ㄏㄤˊ\t50\n銀\tㄧㄣˊ\t5\n",
    )
    .unwrap();
    let readings = lex.word_readings();
    let text = |w: &str| -> Vec<String> { readings[w].iter().map(ToString::to_string).collect() };
    assert_eq!(text("銀行"), ["ㄧㄣˊ", "ㄏㄤˊ"]);
    assert_eq!(text("行"), ["ㄒㄧㄥˊ"]);
    assert!(!readings.contains_key("銀行行"));
}

#[test]
fn readings_pick_the_most_frequent_reading_of_each_character() {
    let lex = MemLexicon::from_tsv("行\tㄒㄧㄥˊ\t90\n行\tㄏㄤˊ\t10\n王\tㄨㄤˊ\t5\n").unwrap();
    let got = lex.readings("王行").unwrap();
    let text: Vec<String> = got.iter().map(ToString::to_string).collect();
    assert_eq!(text, ["ㄨㄤˊ", "ㄒㄧㄥˊ"]);
    assert_eq!(lex.readings("王?"), None);
    assert_eq!(lex.readings(""), Some(Vec::new()));
}

#[test]
fn weights_reorder_candidates_and_survive_boosts() {
    let base = MemLexicon::from_tsv("甲\tㄐㄧㄚˇ\t9\n乙\tㄐㄧㄚˇ\t1\n").unwrap();
    let weighted = base.with_weights(HashMap::from([("乙".to_string(), 3.0)]));
    assert_eq!(texts(&weighted.lookup(&syls("ㄐㄧㄚˇ"))), vec!["乙", "甲"]);
    let boosted = weighted.with_boost(HashMap::from([("甲".to_string(), 0.5)]));
    assert_eq!(texts(&boosted.lookup(&syls("ㄐㄧㄚˇ"))), vec!["乙", "甲"]);
    assert_eq!(texts(&base.lookup(&syls("ㄐㄧㄚˇ"))), vec!["甲", "乙"]);
}

#[test]
fn with_boost_shares_entries_and_leaves_the_original_unchanged() {
    let base = MemLexicon::from_tsv("甲\tㄐㄧㄚˇ\t2\n乙\tㄐㄧㄚˇ\t1\n").unwrap();
    let boosted = base.with_boost(HashMap::from([("乙".to_string(), 5.0)]));
    assert!(Arc::ptr_eq(&base.index, &boosted.index));
    assert_eq!(texts(&base.lookup(&syls("ㄐㄧㄚˇ"))), vec!["甲", "乙"]);
    assert_eq!(texts(&boosted.lookup(&syls("ㄐㄧㄚˇ"))), vec!["乙", "甲"]);
}

#[test]
fn wrong_tone_characters_are_listed_but_do_not_read_as_typed() {
    let lex = MemLexicon::from_tsv("可\tㄎㄜˇ\t1000\n咳\tㄎㄜˊ\t10\n").unwrap();
    let typed = [Syllable::parse("ㄎㄜˊ").unwrap()];
    assert!(lex.lookup(&typed).iter().any(|e| e.text == "可"));
    assert!(lex.reads_as_typed("咳", &typed));
    assert!(!lex.reads_as_typed("可", &typed));
    let pending = Syllable {
        tone: None,
        ..typed[0]
    };
    assert!(lex.reads_as_typed("可", &[pending]));
}

#[test]
fn a_lone_character_keeps_its_typed_tone_over_a_common_homophone() {
    let lex = MemLexicon::from_tsv("是\tㄕˋ\t182405\n使\tㄕˇ\t1000\n").unwrap();
    let hits = lex.lookup(&[Syllable::parse("ㄕˇ").unwrap()]);
    let texts: Vec<&str> = hits.iter().map(|e| e.text.as_str()).collect();
    assert_eq!(texts, ["使", "是"]);
    let only_other_tone = lex.lookup(&[Syllable::parse("ㄕˊ").unwrap()]);
    assert_eq!(only_other_tone.first().map(|e| e.text.as_str()), Some("是"));
}

#[test]
fn corpus_unigrams_shift_the_cost_of_a_word() {
    let base = MemLexicon::from_tsv("在\tㄗㄞˋ\t10\n再\tㄗㄞˋ\t10\n").unwrap();
    let typed = [Syllable::parse("ㄗㄞˋ").unwrap()];
    let tuned = base
        .with_corpus_unigrams_tsv("# x\n在\t1.5\n再\t-0.5\n")
        .unwrap();
    let cost = |lex: &MemLexicon, w: &str| {
        lex.lookup(&typed)
            .into_iter()
            .find(|e| e.text == w)
            .unwrap()
            .cost
    };
    assert!((cost(&base, "在") - cost(&tuned, "在") - 1.5).abs() < 1e-4);
    assert!((cost(&tuned, "再") - cost(&base, "再") - 0.5).abs() < 1e-4);
    assert!(base.with_corpus_unigrams_tsv("在\n").is_err());
}

#[test]
fn text_ending_outside_a_han_run_counts_as_a_sentence_start() {
    let lex = MemLexicon::from_tsv("再\tㄗㄞˋ\t10\n")
        .unwrap()
        .with_corpus_bigrams_tsv("。\t再\t1.0\n好\t再\t2.0\n")
        .unwrap();
    assert_eq!(bigram_after(&lex, "", "再"), 1.0);
    assert_eq!(bigram_after(&lex, "你好，", "再"), 1.0);
    assert_eq!(bigram_after(&lex, "ok ", "再"), 1.0);
    assert_eq!(bigram_after(&lex, "你好", "再"), 2.0);
}
