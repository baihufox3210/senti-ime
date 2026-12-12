use crate::syllable::{Syllable, Tone};
use rustc_hash::FxHashMap;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::ops::Bound;
use std::sync::Arc;

pub const BOUNDARY: &str = "。";

const PENDING_PENALTY: f32 = 0.3;
const FUZZY_TONE_PENALTY: f32 = 8.0;
const LONE_TONE_PENALTY: f32 = 14.0;
const NEUTRAL_TONE_PENALTY: f32 = 2.0;
const USER_WORD_FREQ: f64 = 1000.0;
const COMMON_CHAR_FREQ: f64 = 100.0;
const CHAR_PRIOR_WEIGHT: f32 = 0.05;
const CHAR_PRIOR_CAP: f32 = 4.0;
const CONTEXT_WORD_CHARS: usize = 4;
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

    fn bigram_cap(&self, _prev: &str) -> Option<f32> {
        Some(f32::INFINITY)
    }

    fn completions(&self, _typed: &[Syllable], _before: &str, _n: usize) -> Vec<Completion> {
        Vec::new()
    }

    fn reads_as_typed(&self, _text: &str, _typed: &[Syllable]) -> bool {
        true
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    pub text: String,
    pub extra: usize,
    pub conf: f32,
}

fn is_han(c: char) -> bool {
    matches!(c, '\u{4e00}'..='\u{9fff}' | '\u{3400}'..='\u{4dbf}' | '\u{f900}'..='\u{faff}')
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
    if before.chars().last().is_none_or(|c| !is_han(c)) {
        return lex.bigram(BOUNDARY, next);
    }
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
/// each pair is a next id inside its previous word's sorted block with an f32 bonus (8 bytes per
/// pair, versus roughly 100 for nested string maps).
#[derive(Debug, Default)]
pub struct PairTable {
    ids: FxHashMap<Box<str>, u32>,
    starts: Vec<u32>,
    next: Vec<u32>,
    bonus: Vec<f32>,
    caps: Vec<Option<f32>>,
}

impl PairTable {
    pub fn from_tsv(text: &str) -> Result<Self, String> {
        let mut ids: FxHashMap<Box<str>, u32> = FxHashMap::default();
        let mut rows: Vec<(u64, f32)> = Vec::new();
        let id = |w: &str, ids: &mut FxHashMap<Box<str>, u32>| {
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
        let mut caps: Vec<Option<f32>> = vec![None; ids.len()];
        let mut starts = vec![0u32; ids.len() + 1];
        for &(key, w) in &rows {
            let prev = (key >> 32) as usize;
            caps[prev] = Some(caps[prev].unwrap_or(0.0).max(w));
            starts[prev + 1] += 1;
        }
        for i in 0..ids.len() {
            starts[i + 1] += starts[i];
        }
        Ok(PairTable {
            ids,
            starts,
            next: rows.iter().map(|r| r.0 as u32).collect(),
            bonus: rows.iter().map(|r| r.1).collect(),
            caps,
        })
    }

    pub fn get(&self, prev: &str, next: &str) -> f32 {
        let (Some(&a), Some(&b)) = (self.ids.get(prev), self.ids.get(next)) else {
            return 0.0;
        };
        let (lo, hi) = (
            self.starts[a as usize] as usize,
            self.starts[a as usize + 1] as usize,
        );
        self.next[lo..hi]
            .binary_search(&b)
            .map_or(0.0, |i| self.bonus[lo + i])
    }

    pub fn cap(&self, prev: &str) -> Option<f32> {
        self.ids.get(prev).and_then(|&a| self.caps[a as usize])
    }

    pub fn len(&self) -> usize {
        self.next.len()
    }

    pub fn is_empty(&self) -> bool {
        self.next.is_empty()
    }
}

#[derive(Debug, Default, Clone)]
pub struct MemLexicon {
    index: Arc<Index>,
    common: Arc<HashSet<Syllable>>,
    boost: HashMap<String, f32>,
    weights: Arc<HashMap<String, f32>>,
    corpus_unigrams: Arc<FxHashMap<Box<str>, f32>>,
    bigrams: Arc<FxHashMap<String, FxHashMap<String, f32>>>,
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
            corpus_unigrams: Arc::default(),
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
                _ if key.len() == 1 => LONE_TONE_PENALTY,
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
        let mut bigrams: FxHashMap<String, FxHashMap<String, f32>> = FxHashMap::default();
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
    pub fn with_corpus_unigrams_tsv(&self, text: &str) -> Result<Self, String> {
        let mut table: FxHashMap<Box<str>, f32> = FxHashMap::default();
        for (i, line) in text.lines().enumerate() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let mut cols = line.split('\t');
            let (Some(word), Some(w)) = (cols.next(), cols.next()) else {
                return Err(format!("詞頻修正第 {} 行欄位不足", i + 1));
            };
            let w: f32 = w
                .trim()
                .parse()
                .map_err(|_| format!("詞頻修正第 {} 行加分不是數字", i + 1))?;
            table.insert(word.into(), w);
        }
        table.shrink_to_fit();
        Ok(MemLexicon {
            corpus_unigrams: Arc::new(table),
            ..self.clone()
        })
    }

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
            let weight = self.weights.get(e.text.as_str()).copied().unwrap_or(0.0)
                + self
                    .corpus_unigrams
                    .get(e.text.as_str())
                    .copied()
                    .unwrap_or(0.0);
            let cost = e.cost + penalty - boost - weight;
            best.entry(e.text.as_str())
                .and_modify(|c| *c = c.min(cost))
                .or_insert(cost);
        }
    }
}

impl Lexicon for MemLexicon {
    fn reads_as_typed(&self, text: &str, typed: &[Syllable]) -> bool {
        typed.iter().any(Syllable::is_pending)
            || [&*self.index, &*self.user].iter().any(|index| {
                index
                    .get(typed)
                    .is_some_and(|v| v.iter().any(|e| e.text == text))
            })
    }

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

    fn bigram_cap(&self, prev: &str) -> Option<f32> {
        let user = self
            .bigrams
            .get(prev)
            .map(|m| m.values().fold(0.0, |a: f32, &w| a.max(w)));
        match (user, self.corpus_bigrams.cap(prev)) {
            (None, None) => None,
            (u, c) => Some(u.unwrap_or(0.0) + c.unwrap_or(0.0)),
        }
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
mod tests;
