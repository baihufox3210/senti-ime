use std::collections::HashMap;

use ime_core::MemLexicon;
use ime_core::lexicon::Lexicon;
use ime_core::syllable::Syllable;

const MAX_ALTERNATIVES: usize = 3;
const MAX_REST_CHARS: usize = 24;
const MAX_PREFIX_CHARS: usize = 40;

pub struct Case {
    pub prefix: String,
    pub cands: Vec<String>,
    pub word_chars: usize,
}

pub fn homophone_cases(
    sentence: &str,
    exact: &MemLexicon,
    readings: &HashMap<String, Vec<Syllable>>,
) -> Vec<Case> {
    let chars: Vec<char> = sentence.chars().collect();
    let longest = exact.max_word_len();
    let mut cases = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let found = (1..=longest.min(chars.len() - at)).rev().find_map(|len| {
            let word: String = chars[at..at + len].iter().collect();
            readings.get(&word).map(|r| (len, word, r))
        });
        let Some((len, word, reading)) = found else {
            at += 1;
            continue;
        };
        let alternatives: Vec<String> = exact
            .lookup(reading)
            .into_iter()
            .map(|e| e.text)
            .filter(|t| *t != word && t.chars().count() == len)
            .take(MAX_ALTERNATIVES)
            .collect();
        if !alternatives.is_empty() {
            let rest: String = chars[at + len..].iter().take(MAX_REST_CHARS).collect();
            let prefix_from = at.saturating_sub(MAX_PREFIX_CHARS);
            let prefix: String = chars[prefix_from..at].iter().collect();
            let cands = std::iter::once(&word)
                .chain(&alternatives)
                .map(|w| format!("{w}{rest}"))
                .collect();
            cases.push(Case {
                prefix,
                cands,
                word_chars: len,
            });
        }
        at += len;
    }
    cases
}

pub fn wilson(ok: usize, n: usize) -> (f64, f64) {
    if n == 0 {
        return (0.0, 0.0);
    }
    let z = 1.96_f64;
    let n = n as f64;
    let p = ok as f64 / n;
    let denom = 1.0 + z * z / n;
    let centre = (p + z * z / (2.0 * n)) / denom;
    let half = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt() / denom;
    (
        100.0 * (centre - half).max(0.0),
        100.0 * (centre + half).min(1.0),
    )
}

pub struct Outcome {
    pub rank: usize,
    pub margin: f32,
}

pub fn judge(scores: &[f32]) -> Option<Outcome> {
    let gold = *scores.first()?;
    if !gold.is_finite() {
        return None;
    }
    let rank = scores[1..].iter().filter(|&&s| s > gold).count();
    let best_other = scores[1..]
        .iter()
        .copied()
        .filter(|s| s.is_finite())
        .fold(f32::NEG_INFINITY, f32::max);
    Some(Outcome {
        rank,
        margin: gold - best_other,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex() -> MemLexicon {
        MemLexicon::from_tsv(
            "在\tㄗㄞˋ\t90\n再\tㄗㄞˋ\t80\n載\tㄗㄞˋ\t5\n家\tㄐㄧㄚ\t50\n加\tㄐㄧㄚ\t40\n我\tㄨㄛˇ\t90\n",
        )
        .unwrap()
        .with_exact_matching(true, true)
    }

    #[test]
    fn homophone_cases_use_the_remainder_of_the_sentence() {
        let lex = lex();
        let readings = lex.word_readings();
        let cases = homophone_cases("我在家", &lex, &readings);
        assert_eq!(cases.len(), 2);
        assert_eq!(cases[0].word_chars, 1);
        assert_eq!(cases[0].prefix, "我");
        assert_eq!(cases[0].cands, ["在家", "再家", "載家"]);
        assert_eq!(cases[1].prefix, "我在");
        assert_eq!(cases[1].cands, ["家", "加"]);
    }

    #[test]
    fn sentences_without_homophones_make_no_cases() {
        let lex = lex();
        let readings = lex.word_readings();
        assert!(homophone_cases("我我", &lex, &readings).is_empty());
        assert!(homophone_cases("abc", &lex, &readings).is_empty());
    }

    #[test]
    fn judge_ranks_gold_among_the_alternatives() {
        let o = judge(&[-1.0, -3.0, -0.5]).unwrap();
        assert_eq!(o.rank, 1);
        assert!((o.margin - (-0.5)).abs() < 1e-6);
        assert_eq!(judge(&[-1.0, -3.0]).unwrap().rank, 0);
        assert!(judge(&[f32::NEG_INFINITY, -1.0]).is_none());
    }

    #[test]
    fn wilson_interval_brackets_the_proportion() {
        let (lo, hi) = wilson(80, 100);
        assert!(lo < 80.0 && 80.0 < hi);
        assert!((lo - 71.1).abs() < 0.3 && (hi - 86.7).abs() < 0.3);
        assert_eq!(wilson(0, 0), (0.0, 0.0));
        assert!(wilson(100, 100).1 <= 100.0);
    }
}
