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
    assert!(log_prob(&logits, LlamaToken(2)).unwrap() > log_prob(&logits, LlamaToken(0)).unwrap());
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
    let mut p = crate::Predictor::new(Box::new(real_model()), crate::PredictorConfig::default());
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
