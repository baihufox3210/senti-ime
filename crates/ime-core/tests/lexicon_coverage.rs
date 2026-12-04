use ime_core::MemLexicon;
use ime_core::decoder::Decoder;
use ime_core::segment::{Span, SpanKind};
use ime_core::syllable::Syllable;

#[test]
#[ignore = "需要完整詞庫：IME_LEXICON=路徑 cargo test -p ime-core --test lexicon_coverage -- --ignored"]
fn every_entry_is_a_candidate_for_its_reading() {
    let path = std::env::var("IME_LEXICON").expect("未設定 IME_LEXICON");
    let src = std::fs::read_to_string(path).unwrap();
    let lex = MemLexicon::from_tsv(&src).unwrap();
    let dec = Decoder::default();
    let mut missing = Vec::new();
    for line in src.lines().filter(|l| !l.starts_with('#')) {
        let mut cols = line.split('\t');
        let (Some(word), Some(zy)) = (cols.next(), cols.next()) else {
            continue;
        };
        let Some(syls) = zy
            .split_whitespace()
            .map(Syllable::parse)
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        if syls.len() != word.chars().count() || syls.len() > 6 {
            continue;
        }
        let spans: Vec<Span> = syls
            .iter()
            .enumerate()
            .map(|(i, s)| Span {
                start: i,
                end: i + 1,
                kind: SpanKind::Zhuyin(*s),
            })
            .collect();
        let got = dec.candidates_ending_at(&spans, &lex, syls.len());
        if !got
            .iter()
            .any(|c| c.text == word && c.syllables == syls.len())
        {
            missing.push(format!("{word}\t{zy}"));
        }
    }
    assert!(
        missing.is_empty(),
        "{} 筆無法出現在候選清單：{:?}",
        missing.len(),
        &missing[..missing.len().min(20)]
    );
}
