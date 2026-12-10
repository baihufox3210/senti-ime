use crate::syllable::{Syllable, Tone};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::ops::Bound;
use std::sync::Arc;

const PENDING_PENALTY: f32 = 0.3;
const FUZZY_TONE_PENALTY: f32 = 6.0;
const NEUTRAL_TONE_PENALTY: f32 = 2.0;
const USER_WORD_FREQ: f64 = 1000.0;
const COMMON_CHAR_FREQ: f64 = 100.0;
const CHAR_PRIOR_WEIGHT: f32 = 0.05;
const CHAR_PRIOR_CAP: f32 = 4.0;
const CONTEXT_WORD_CHARS: usize = 4;
/// How strongly the word before a half-typed word shifts what it is likely to become: the
/// word-pair bonus is multiplied by this before it joins the probability.
const COMPLETION_CONTEXT_WEIGHT: f32 = 0.6;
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

fn char_participation(
    counts: &HashMap<(Box<[Syllable]>, String), f64>,
) -> HashMap<(char, Syllable), f64> {
    let mut out: HashMap<(char, Syllable), f64> = HashMap::new();
    for ((syls, text), freq) in counts {
        if syls.len() < 2 || text.chars().count() != syls.len() {
            continue;
        }
        for (c, y) in text.chars().zip(syls.iter()) {
            *out.entry((c, *y)).or_insert(0.0) += freq;
        }
    }
    out
}

fn apply_char_prior(
    syl: Syllable,
    entries: &mut [Entry],
    participation: &HashMap<(char, Syllable), f64>,
) {
    let score = |e: &Entry| {
        let mut cs = e.text.chars();
        match (cs.next(), cs.next()) {
            (Some(c), None) => {
                Some((participation.get(&(c, syl)).copied().unwrap_or(0.0) + 1.0).ln() as f32)
            }
            _ => None,
        }
    };
    let Some(best) = entries.iter().filter_map(score).reduce(f32::max) else {
        return;
    };
    for e in entries.iter_mut() {
        if let Some(s) = score(e) {
            e.cost += CHAR_PRIOR_WEIGHT * (best - s).min(CHAR_PRIOR_CAP);
        }
    }
}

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

    fn bigram(&self, _prev: &str, _next: &str) -> f32 {
        0.0
    }

    fn completions(&self, _typed: &[Syllable], _before: &str, _n: usize) -> Vec<Completion> {
        Vec::new()
    }
}

/// A longer word that the syllables typed so far could still become. `conf` is the share of the
/// probability mass of everything those syllables can be (the words they already spell included)
/// that belongs to this word.
#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    pub text: String,
    pub extra: usize,
    pub conf: f32,
}

pub fn context_tail(text: &str) -> &str {
    let start = text
        .char_indices()
        .rev()
        .nth(CONTEXT_WORD_CHARS - 1)
        .map_or(0, |(i, _)| i);
    &text[start..]
}

pub fn bigram_after(lex: &dyn Lexicon, before: &str, next: &str) -> f32 {
    before
        .char_indices()
        .rev()
        .take(CONTEXT_WORD_CHARS)
        .map(|(i, _)| lex.bigram(&before[i..], next))
        .fold(0.0, f32::max)
}

pub fn bigram_before(lex: &dyn Lexicon, prev: &str, after: &str) -> f32 {
    after
        .char_indices()
        .take(CONTEXT_WORD_CHARS)
        .map(|(i, c)| lex.bigram(prev, &after[..i + c.len_utf8()]))
        .fold(0.0, f32::max)
}

/// Read-only word-pair table, compact enough for millions of pairs: words are interned once and
/// each pair is a sorted `(prev id, next id)` key with an f32 bonus (12 bytes per pair, versus
/// roughly 100 for nested string maps).
#[derive(Debug, Default)]
pub struct PairTable {
    ids: HashMap<Box<str>, u32>,
    keys: Vec<u64>,
    bonus: Vec<f32>,
}

impl PairTable {
    pub fn from_tsv(text: &str) -> Result<Self, String> {
        let mut ids: HashMap<Box<str>, u32> = HashMap::new();
        let mut rows: Vec<(u64, f32)> = Vec::new();
        let id = |w: &str, ids: &mut HashMap<Box<str>, u32>| {
            let n = ids.len() as u32;
            *ids.entry(w.into()).or_insert(n)
        };
        for (i, line) in text.lines().enumerate() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let mut cols = line.split('\t');
            let (Some(prev), Some(next), Some(w)) = (cols.next(), cols.next(), cols.next()) else {
                return Err(format!("bigram 第 {} 行欄位不足", i + 1));
            };
            let w: f32 = w
                .trim()
                .parse()
                .map_err(|_| format!("bigram 第 {} 行加分不是數字", i + 1))?;
            let key = (u64::from(id(prev, &mut ids)) << 32) | u64::from(id(next, &mut ids));
            rows.push((key, w));
        }
        rows.sort_unstable_by_key(|r| r.0);
        rows.dedup_by_key(|r| r.0);
        ids.shrink_to_fit();
        Ok(PairTable {
            ids,
            keys: rows.iter().map(|r| r.0).collect(),
            bonus: rows.iter().map(|r| r.1).collect(),
        })
    }

    pub fn get(&self, prev: &str, next: &str) -> f32 {
        let (Some(&a), Some(&b)) = (self.ids.get(prev), self.ids.get(next)) else {
            return 0.0;
        };
        let key = (u64::from(a) << 32) | u64::from(b);
        self.keys.binary_search(&key).map_or(0.0, |i| self.bonus[i])
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

#[derive(Debug, Default, Clone)]
pub struct MemLexicon {
    index: Arc<Index>,
    common: Arc<HashSet<Syllable>>,
    boost: HashMap<String, f32>,
    weights: Arc<HashMap<String, f32>>,
    bigrams: Arc<HashMap<String, HashMap<String, f32>>>,
    corpus_bigrams: Arc<PairTable>,
    total: f64,
    user: Arc<Index>,
    exact_tones: bool,
}

#[derive(Debug, Default)]
struct Index {
    words: BTreeMap<Syllables, Vec<(Syllables, Vec<Entry>)>>,
    max_len: usize,
}

impl Index {
    fn entries_mut(&mut self, key: Syllables) -> &mut Vec<Entry> {
        self.max_len = self.max_len.max(key.len());
        let group = self.words.entry(toneless(&key)).or_default();
        let i = match group.iter().position(|(k, _)| *k == key) {
            Some(i) => i,
            None => {
                group.push((key, Vec::new()));
                group.len() - 1
            }
        };
        &mut group[i].1
    }

    fn get(&self, key: &[Syllable]) -> Option<&Vec<Entry>> {
        self.words
            .get(&*toneless(key))?
            .iter()
            .find(|(k, _)| **k == *key)
            .map(|(_, v)| v)
    }

    fn sounding(&self, base: &[Syllable]) -> &[(Syllables, Vec<Entry>)] {
        self.words.get(base).map_or(&[], Vec::as_slice)
    }

    fn longer<'a>(
        &'a self,
        base: &'a [Syllable],
    ) -> impl Iterator<Item = &'a (Syllables, Vec<Entry>)> {
        self.words
            .range::<[Syllable], _>((Bound::Included(base), Bound::Unbounded))
            .take_while(move |(k, _)| k.starts_with(base))
            .flat_map(|(_, group)| group.iter())
            .filter(move |(k, _)| k.len() > base.len())
    }

    fn has_prefix(&self, base: &[Syllable]) -> bool {
        self.words
            .range::<[Syllable], _>((Bound::Included(base), Bound::Unbounded))
            .next()
            .is_some_and(|(k, _)| k.starts_with(base))
    }

    fn iter(&self) -> impl Iterator<Item = (&Syllables, &Vec<Entry>)> {
        self.words.values().flatten().map(|(k, v)| (k, v))
    }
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
        let mut index = Index::default();
        let mut common = HashSet::new();
        let participation = char_participation(&counts);

        for ((syls, text), freq) in counts {
            if let [y] = *syls
                && freq >= COMMON_CHAR_FREQ
                && text.chars().count() == 1
            {
                common.insert(y);
            }
            let cost = (total / freq).ln() as f32;
            index.entries_mut(syls).push(Entry { text, cost });
        }
        for (key, v) in index.words.values_mut().flatten() {
            if let [y] = **key {
                apply_char_prior(y, v, &participation);
            }
            v.sort_by(|a, b| a.cost.total_cmp(&b.cost).then_with(|| a.text.cmp(&b.text)));
        }
        MemLexicon {
            index: Arc::new(index),
            common: Arc::new(common),
            boost: HashMap::new(),
            weights: Arc::default(),
            bigrams: Arc::default(),
            corpus_bigrams: Arc::default(),
            total,
            user: Arc::default(),
            exact_tones: false,
        }
    }

    pub fn with_exact_tones(&self, tones: bool) -> Self {
        MemLexicon {
            exact_tones: tones,
            ..self.clone()
        }
    }

    fn tone_penalty(&self, typed: &[Syllable], key: &[Syllable]) -> Option<f32> {
        let mut total = 0.0;
        let mut wrong = 0;
        for (q, k) in typed.iter().zip(key.iter()) {
            total += match () {
                _ if q.tone == k.tone => 0.0,
                _ if q.is_pending() => PENDING_PENALTY,
                _ if key.len() > 1 && k.tone == Some(Tone::T5) => NEUTRAL_TONE_PENALTY,
                _ if self.exact_tones || wrong > 0 => return None,
                _ => {
                    wrong += 1;
                    FUZZY_TONE_PENALTY
                }
            };
        }
        Some(total)
    }

    pub fn len(&self) -> usize {
        self.index.iter().map(|(_, v)| v.len()).sum()
    }

    pub fn word_readings(&self) -> HashMap<String, Vec<Syllable>> {
        let mut best: HashMap<&str, (f32, &[Syllable])> = HashMap::new();
        for (key, entries) in self.index.iter() {
            for e in entries {
                if e.text.chars().count() == key.len()
                    && best
                        .get(e.text.as_str())
                        .is_none_or(|&(c, k)| (e.cost, &**key) < (c, k))
                {
                    best.insert(&e.text, (e.cost, key));
                }
            }
        }
        best.into_iter()
            .map(|(text, (_, key))| (text.to_string(), key.to_vec()))
            .collect()
    }

    pub fn readings(&self, text: &str) -> Option<Vec<Syllable>> {
        let wanted: HashSet<char> = text.chars().collect();
        let mut best: HashMap<char, (f32, Syllable)> = HashMap::new();
        for (key, entries) in self.index.iter() {
            let [syl] = **key else {
                continue;
            };
            for e in entries {
                let mut cs = e.text.chars();
                let (Some(c), None) = (cs.next(), cs.next()) else {
                    continue;
                };
                if wanted.contains(&c) && best.get(&c).is_none_or(|(cost, _)| e.cost < *cost) {
                    best.insert(c, (e.cost, syl));
                }
            }
        }
        text.chars()
            .map(|c| best.get(&c).map(|(_, syl)| *syl))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.index.words.is_empty()
    }

    pub fn set_boost(&mut self, boost: HashMap<String, f32>) {
        self.boost = boost;
    }

    pub fn with_weights(&self, weights: HashMap<String, f32>) -> Self {
        MemLexicon {
            weights: Arc::new(weights),
            ..self.clone()
        }
    }

    pub fn with_boost(&self, boost: HashMap<String, f32>) -> Self {
        MemLexicon {
            boost,
            ..self.clone()
        }
    }

    pub fn with_bigrams(&self, pairs: HashMap<(String, String), f32>) -> Self {
        let mut bigrams: HashMap<String, HashMap<String, f32>> = HashMap::new();
        for ((prev, next), w) in pairs {
            bigrams.entry(prev).or_default().insert(next, w);
        }
        MemLexicon {
            bigrams: Arc::new(bigrams),
            ..self.clone()
        }
    }

    /// Corpus word-pair bonuses (`前詞<TAB>後詞<TAB>加分`, natural-log units, `#` comments).
    /// They are kept apart from the user's own pairs (`with_bigrams`), which are refreshed while
    /// typing, and the two are added when looked up.
    pub fn with_corpus_bigrams_tsv(&self, text: &str) -> Result<Self, String> {
        Ok(MemLexicon {
            corpus_bigrams: Arc::new(PairTable::from_tsv(text)?),
            ..self.clone()
        })
    }

    pub fn with_user_words(&self, words: &[(String, String, u32)]) -> Self {
        let mut user = Index::default();
        for (zhuyin, text, n) in words {
            let Some(key) = zhuyin
                .split_whitespace()
                .map(Syllable::parse)
                .collect::<Option<Syllables>>()
            else {
                continue;
            };
            if key.is_empty() || key.len() != text.chars().count() {
                continue;
            }
            let own = (self.total.max(1.0) / (USER_WORD_FREQ * f64::from(*n))).ln() as f32;
            let top = self
                .index
                .get(&key)
                .and_then(|v| v.first())
                .map(|e| e.cost - 0.1);
            let cost = top.map_or(own, |t| t.min(own));
            user.entries_mut(key).push(Entry {
                text: text.clone(),
                cost,
            });
        }
        MemLexicon {
            user: Arc::new(user),
            ..self.clone()
        }
    }

    fn accumulate<'a>(&self, entries: &'a [Entry], penalty: f32, best: &mut HashMap<&'a str, f32>) {
        for e in entries {
            let boost = self.boost.get(e.text.as_str()).copied().unwrap_or(0.0);
            let weight = self.weights.get(e.text.as_str()).copied().unwrap_or(0.0);
            let cost = e.cost + penalty - boost - weight;
            best.entry(e.text.as_str())
                .and_modify(|c| *c = c.min(cost))
                .or_insert(cost);
        }
    }
}

impl Lexicon for MemLexicon {
    fn lookup(&self, syls: &[Syllable]) -> Vec<Entry> {
        let base = toneless(syls);
        let mut best: HashMap<&str, f32> = HashMap::new();
        for index in [&*self.index, &*self.user] {
            for (key, entries) in index.sounding(&base) {
                let Some(penalty) = self.tone_penalty(syls, key) else {
                    continue;
                };
                self.accumulate(entries, penalty, &mut best);
            }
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
        self.index.max_len.max(self.user.max_len).max(1)
    }

    fn has_prefix(&self, syls: &[Syllable]) -> bool {
        let base = toneless(syls);
        let known = |q: &Syllables| self.index.has_prefix(q) || self.user.has_prefix(q);
        syls.is_empty() || known(&base)
    }

    fn is_common_syllable(&self, syl: &Syllable) -> bool {
        self.common.contains(syl)
    }

    fn completions(&self, typed: &[Syllable], before: &str, n: usize) -> Vec<Completion> {
        if typed.is_empty() {
            return Vec::new();
        }
        let base = toneless(typed);
        let mut best: HashMap<&str, (f32, usize)> = HashMap::new();
        for index in [&*self.index, &*self.user] {
            for (key, entries) in index.longer(&base) {
                let Some(penalty) = self.tone_penalty(typed, key) else {
                    continue;
                };
                let mut costs: HashMap<&str, f32> = HashMap::new();
                self.accumulate(entries, penalty, &mut costs);
                for (text, cost) in costs {
                    if text.chars().count() == key.len()
                        && best.get(text).is_none_or(|&(c, _)| cost < c)
                    {
                        best.insert(text, (cost, key.len() - typed.len()));
                    }
                }
            }
        }
        let mass = |text: &str, cost: f32| {
            f64::from(COMPLETION_CONTEXT_WEIGHT * bigram_after(self, before, text) - cost).exp()
        };
        let exact: f64 = self
            .lookup(typed)
            .iter()
            .map(|e| mass(&e.text, e.cost))
            .sum();
        let total = exact + best.iter().map(|(t, &(c, _))| mass(t, c)).sum::<f64>();
        let mut out: Vec<Completion> = best
            .into_iter()
            .map(|(text, (cost, extra))| Completion {
                text: text.to_string(),
                extra,
                conf: (mass(text, cost) / total) as f32,
            })
            .collect();
        out.sort_by(|a, b| b.conf.total_cmp(&a.conf).then_with(|| a.text.cmp(&b.text)));
        out.truncate(n);
        out
    }

    fn bigram(&self, prev: &str, next: &str) -> f32 {
        let user = self
            .bigrams
            .get(prev)
            .and_then(|m| m.get(next))
            .copied()
            .unwrap_or(0.0);
        user + self.corpus_bigrams.get(prev, next)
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
        let text =
            |w: &str| -> Vec<String> { readings[w].iter().map(ToString::to_string).collect() };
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
}
