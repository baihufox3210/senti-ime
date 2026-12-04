use crate::syllable::{Syllable, Tone};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

const PENDING_PENALTY: f32 = 0.3;
const FUZZY_TONE_PENALTY: f32 = 6.0;
const NEUTRAL_TONE_PENALTY: f32 = 2.0;
const COMMON_CHAR_FREQ: f64 = 100.0;
const FREQ_ERR: &str = "頻率必須是大於 0 的有限數字";

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub text: String,
    pub cost: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexiconError {
    pub line: usize,
    pub reason: &'static str,
}

impl fmt::Display for LexiconError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "字典第 {} 行：{}", self.line, self.reason)
    }
}

impl std::error::Error for LexiconError {}

type Syllables = Box<[Syllable]>;

fn toneless(syls: &[Syllable]) -> Syllables {
    syls.iter().map(|s| Syllable { tone: None, ..*s }).collect()
}

fn bad(line: usize, reason: &'static str) -> LexiconError {
    LexiconError { line, reason }
}

fn parse_freq(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|f| f.is_finite() && *f > 0.0)
}

fn data_lines(src: &str) -> impl Iterator<Item = (usize, &str)> {
    src.lines()
        .enumerate()
        .map(|(i, raw)| (i + 1, raw.trim_end_matches('\r')))
        .filter(|(_, l)| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('#')
        })
}

fn parse_row(line_no: usize, line: &str) -> Result<(&str, Vec<Syllable>, f64), LexiconError> {
    let mut cols = line.split('\t');
    let word = cols
        .next()
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .ok_or_else(|| bad(line_no, "詞不可為空"))?;
    let zhuyin = cols.next().ok_or_else(|| bad(line_no, "缺少注音欄"))?;
    let syls = zhuyin
        .split_whitespace()
        .map(|s| {
            Syllable::parse(s).map(|y| {
                if y.is_pending() {
                    y.with_tone(Tone::T1)
                } else {
                    y
                }
            })
        })
        .collect::<Option<Vec<_>>>()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| bad(line_no, "注音音節無效"))?;
    let freq = match cols.next() {
        None => 1.0,
        Some(f) => parse_freq(f.trim()).ok_or_else(|| bad(line_no, FREQ_ERR))?,
    };
    if cols.next().is_some() {
        return Err(bad(line_no, "欄位過多"));
    }
    Ok((word, syls, freq))
}

pub trait Lexicon: Send + Sync {
    fn lookup(&self, syls: &[Syllable]) -> Vec<Entry>;
    fn max_word_len(&self) -> usize;

    fn has_prefix(&self, _syls: &[Syllable]) -> bool {
        true
    }

    fn is_common_syllable(&self, _syl: &Syllable) -> bool {
        false
    }
}

#[derive(Debug, Default, Clone)]
pub struct MemLexicon {
    map: Arc<HashMap<Box<[Syllable]>, Vec<Entry>>>,
    variants: Arc<HashMap<Syllables, Vec<Syllables>>>,
    prefixes: Arc<HashSet<Box<[Syllable]>>>,
    max_len: usize,
    common: Arc<HashSet<Syllable>>,
    boost: HashMap<String, f32>,
}

impl MemLexicon {
    pub fn from_tsv(src: &str) -> Result<Self, LexiconError> {
        let mut counts: HashMap<(Box<[Syllable]>, String), f64> = HashMap::new();
        for (line_no, line) in data_lines(src) {
            let (word, syls, freq) = parse_row(line_no, line)?;
            *counts
                .entry((syls.into_boxed_slice(), word.to_owned()))
                .or_insert(0.0) += freq;
        }
        Ok(Self::build(counts))
    }

    fn build(counts: HashMap<(Box<[Syllable]>, String), f64>) -> Self {
        let total: f64 = counts.values().sum();
        let mut map: HashMap<Box<[Syllable]>, Vec<Entry>> = HashMap::new();
        let mut prefixes: HashSet<Box<[Syllable]>> = HashSet::new();
        let mut max_len = 0;
        let mut common = HashSet::new();

        for ((syls, text), freq) in counts {
            max_len = max_len.max(syls.len());
            if let [y] = *syls
                && freq >= COMMON_CHAR_FREQ
                && text.chars().count() == 1
            {
                common.insert(y);
            }
            for i in 1..=syls.len() {
                prefixes.insert(toneless(&syls[..i]));
            }
            let cost = (total / freq).ln() as f32;
            map.entry(syls).or_default().push(Entry { text, cost });
        }
        for v in map.values_mut() {
            v.sort_by(|a, b| a.cost.total_cmp(&b.cost).then_with(|| a.text.cmp(&b.text)));
        }
        let mut variants: HashMap<Syllables, Vec<Syllables>> = HashMap::new();
        for key in map.keys() {
            variants.entry(toneless(key)).or_default().push(key.clone());
        }
        MemLexicon {
            map: Arc::new(map),
            variants: Arc::new(variants),
            prefixes: Arc::new(prefixes),
            max_len,
            common: Arc::new(common),
            boost: HashMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.map.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn set_boost(&mut self, boost: HashMap<String, f32>) {
        self.boost = boost;
    }

    pub fn with_boost(&self, boost: HashMap<String, f32>) -> Self {
        MemLexicon {
            boost,
            ..self.clone()
        }
    }

    fn accumulate<'a>(&'a self, syls: &[Syllable], penalty: f32, best: &mut HashMap<&'a str, f32>) {
        let Some(entries) = self.map.get(syls) else {
            return;
        };
        for e in entries {
            let boost = self.boost.get(e.text.as_str()).copied().unwrap_or(0.0);
            let cost = e.cost + penalty - boost;
            best.entry(e.text.as_str())
                .and_modify(|c| *c = c.min(cost))
                .or_insert(cost);
        }
    }
}

impl Lexicon for MemLexicon {
    fn lookup(&self, syls: &[Syllable]) -> Vec<Entry> {
        let Some(keys) = self.variants.get(&toneless(syls)) else {
            return Vec::new();
        };
        let mut best: HashMap<&str, f32> = HashMap::new();
        for key in keys {
            let penalty = syls
                .iter()
                .zip(key.iter())
                .map(|(q, k)| match () {
                    _ if q.tone == k.tone => 0.0,
                    _ if q.is_pending() => PENDING_PENALTY,
                    _ if key.len() > 1 && k.tone == Some(Tone::T5) => NEUTRAL_TONE_PENALTY,
                    _ => FUZZY_TONE_PENALTY,
                })
                .sum();
            self.accumulate(key, penalty, &mut best);
        }

        let mut out: Vec<Entry> = best
            .into_iter()
            .map(|(text, cost)| Entry {
                text: text.to_owned(),
                cost,
            })
            .collect();
        out.sort_by(|a, b| a.cost.total_cmp(&b.cost).then_with(|| a.text.cmp(&b.text)));
        out
    }

    fn max_word_len(&self) -> usize {
        self.max_len.max(1)
    }

    fn has_prefix(&self, syls: &[Syllable]) -> bool {
        syls.is_empty() || self.prefixes.contains(&toneless(syls))
    }

    fn is_common_syllable(&self, syl: &Syllable) -> bool {
        self.common.contains(syl)
    }
}

const COMMON_RANK: usize = 2000;
const EDIT_ALPHABET: &str = "abcdefghijklmnopqrstuvwxyz'";

#[derive(Debug, Default)]
pub struct EnglishLexicon {
    words: HashMap<String, f32>,
    sorted: Vec<String>,
    common: f32,
}

impl EnglishLexicon {
    pub fn from_list(src: &str) -> Result<Self, LexiconError> {
        let mut words: HashMap<String, f32> = HashMap::new();
        for (line_no, line) in data_lines(src) {
            let mut cols = line.split('\t');
            let word = cols
                .next()
                .map(str::trim)
                .filter(|w| !w.is_empty())
                .ok_or_else(|| bad(line_no, "詞不可為空"))?
                .to_lowercase();
            let freq = match cols.next() {
                None => 1.0,
                Some(f) => parse_freq(f.trim()).ok_or_else(|| bad(line_no, FREQ_ERR))? as f32,
            };
            if cols.next().is_some() {
                return Err(bad(line_no, "欄位過多"));
            }
            words
                .entry(word)
                .and_modify(|f| *f = f.max(freq))
                .or_insert(freq);
        }
        let mut lex = EnglishLexicon {
            words,
            ..Default::default()
        };
        lex.reindex();
        Ok(lex)
    }

    fn reindex(&mut self) {
        self.sorted = self.words.keys().cloned().collect();
        self.sorted.sort_unstable();
        self.common = if self.words.len() <= COMMON_RANK {
            0.0
        } else {
            let mut f: Vec<f32> = self.words.values().copied().collect();
            let (_, nth, _) = f.select_nth_unstable_by(COMMON_RANK - 1, |a, b| b.total_cmp(a));
            *nth
        };
    }

    pub fn freq(&self, w: &str) -> Option<f32> {
        if w.chars().any(char::is_uppercase) {
            self.words.get(&w.to_lowercase()).copied()
        } else {
            self.words.get(w).copied()
        }
    }

    pub fn contains(&self, w: &str) -> bool {
        self.freq(w).is_some()
    }

    pub fn is_common(&self, w: &str) -> bool {
        self.freq(w).is_some_and(|f| f >= self.common)
    }

    fn by_freq(&self, mut words: Vec<String>, n: usize) -> Vec<String> {
        words.sort_by(|a, b| {
            let fa = self.words.get(a).copied().unwrap_or(0.0);
            let fb = self.words.get(b).copied().unwrap_or(0.0);
            fb.total_cmp(&fa).then_with(|| a.cmp(b))
        });
        words.dedup();
        words.truncate(n);
        words
    }

    pub fn completions(&self, prefix: &str, n: usize) -> Vec<String> {
        let prefix = prefix.to_lowercase();
        if prefix.is_empty() {
            return Vec::new();
        }
        let from = self
            .sorted
            .partition_point(|w| w.as_str() < prefix.as_str());
        let hits = self.sorted[from..]
            .iter()
            .take_while(|w| w.starts_with(&prefix))
            .filter(|w| **w != prefix)
            .cloned()
            .collect();
        self.by_freq(hits, n)
    }

    pub fn corrections(&self, word: &str, n: usize) -> Vec<String> {
        let word = word.to_lowercase();
        let chars: Vec<char> = word.chars().collect();
        let mut hits = Vec::new();
        let mut keep = |cand: String| {
            if cand != word && self.words.contains_key(&cand) {
                hits.push(cand);
            }
        };
        for i in 0..=chars.len() {
            let (l, r) = chars.split_at(i);
            let l: String = l.iter().collect();
            if let Some((_, rest)) = r.split_first() {
                let rest: String = rest.iter().collect();
                keep(format!("{l}{rest}"));
                for c in EDIT_ALPHABET.chars() {
                    keep(format!("{l}{c}{rest}"));
                }
            }
            if let [a, b, rest @ ..] = r {
                let rest: String = rest.iter().collect();
                keep(format!("{l}{b}{a}{rest}"));
            }
            let r: String = r.iter().collect();
            for c in EDIT_ALPHABET.chars() {
                keep(format!("{l}{c}{r}"));
            }
        }
        self.by_freq(hits, n)
    }

    pub fn add(&mut self, w: &str) {
        let w = w.trim();
        if w.is_empty() {
            return;
        }
        self.words.entry(w.to_lowercase()).or_insert(1.0);
        self.reindex();
    }
}

#[cfg(test)]
mod tests {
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
        assert!((other[0].cost - exact - FUZZY_TONE_PENALTY).abs() < 1e-4);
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
        let lex = MemLexicon::from_tsv(
            "一\tㄧ\t1\n甲乙丙\tㄐㄧㄚˇ ㄧˇ ㄅㄧㄥˇ\t1\n甲乙\tㄐㄧㄚˇ ㄧˇ\t1\n",
        )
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
        let lex =
            MemLexicon::from_tsv("音\tㄧㄣ\t300\n塞\tㄙㄟ\t1\n因為\tㄧㄣ ㄨㄟˋ\t500\n").unwrap();
        assert!(lex.is_common_syllable(&syl("ㄧㄣˉ")));
        assert!(!lex.is_common_syllable(&syl("ㄙㄟˉ")));
        assert!(!lex.is_common_syllable(&syl("ㄨㄟˋ")));
    }

    #[test]
    fn with_boost_shares_entries_and_leaves_the_original_unchanged() {
        let base = MemLexicon::from_tsv("甲\tㄐㄧㄚˇ\t2\n乙\tㄐㄧㄚˇ\t1\n").unwrap();
        let boosted = base.with_boost(HashMap::from([("乙".to_string(), 5.0)]));
        assert!(Arc::ptr_eq(&base.map, &boosted.map));
        assert_eq!(texts(&base.lookup(&syls("ㄐㄧㄚˇ"))), vec!["甲", "乙"]);
        assert_eq!(texts(&boosted.lookup(&syls("ㄐㄧㄚˇ"))), vec!["乙", "甲"]);
    }
}
