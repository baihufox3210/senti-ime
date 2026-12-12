use std::collections::HashMap;
use std::io::{self, BufRead, BufWriter, Write};
use std::path::Path;

use ime_core::lexicon::BOUNDARY;
use rustc_hash::FxHashMap;

pub const NGRAM_USAGE: &str = "用法：ime-cli ngram --out 目錄 [--min-count N] [--weight W] [--unigram-weight U] [--unigram-cap C] [--min-bonus B] < 語料.txt";

const ID_BITS: u32 = 24;
const UNKNOWN_COST: f32 = 20.0;
const UNIGRAM_MIN_BONUS: f64 = 0.05;

pub struct NgramOpts {
    pub out: String,
    pub min_count: u32,
    pub weight: f64,
    pub unigram_weight: f64,
    pub unigram_cap: f64,
    pub min_bonus: f64,
}

pub struct Vocab {
    words: Vec<String>,
    costs: Vec<f32>,
    index: FxHashMap<String, u32>,
    max_chars: usize,
}

impl Vocab {
    pub fn from_tsv(text: &str) -> Result<Vocab, String> {
        let mut freq: HashMap<&str, f64> = HashMap::new();
        for line in text.lines() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let mut cols = line.split('\t');
            let (Some(word), Some(_), Some(f)) = (cols.next(), cols.next(), cols.next()) else {
                continue;
            };
            let Ok(f) = f.trim().parse::<f64>() else {
                continue;
            };
            if f > 0.0 && word.chars().all(is_han) {
                *freq.entry(word).or_default() += f;
            }
        }
        let total: f64 = freq.values().sum();
        let mut rows: Vec<(&str, f64)> = freq.into_iter().collect();
        rows.sort_by(|a, b| a.0.cmp(b.0));
        if rows.len() + 2 >= 1 << ID_BITS {
            return Err(format!("詞庫太大：{} 個詞", rows.len()));
        }
        let mut words = vec![String::new(), BOUNDARY.to_string()];
        let mut costs = vec![UNKNOWN_COST, 0.0];
        let mut index = FxHashMap::default();
        let mut max_chars = 1;
        for (w, f) in rows {
            max_chars = max_chars.max(w.chars().count());
            index.insert(w.to_string(), words.len() as u32);
            words.push(w.to_string());
            costs.push((total / f).ln() as f32);
        }
        Ok(Vocab {
            words,
            costs,
            index,
            max_chars,
        })
    }

    pub fn segment(&self, run: &[char], out: &mut Vec<u32>) {
        let n = run.len();
        let mut best = vec![(f32::INFINITY, 0usize, 0u32); n + 1];
        best[0].0 = 0.0;
        let mut buf = String::new();
        for i in 0..n {
            let base = best[i].0;
            if !base.is_finite() {
                continue;
            }
            buf.clear();
            for l in 1..=self.max_chars.min(n - i) {
                buf.push(run[i + l - 1]);
                let (id, cost) = match self.index.get(buf.as_str()) {
                    Some(&id) => (id, self.costs[id as usize]),
                    None if l == 1 => (0, UNKNOWN_COST),
                    None => continue,
                };
                if base + cost < best[i + l].0 {
                    best[i + l] = (base + cost, i, id);
                }
            }
        }
        let start = out.len();
        let mut pos = n;
        while pos > 0 {
            let (_, from, id) = best[pos];
            out.push(id);
            pos = from;
        }
        out[start..].reverse();
    }

    pub fn word(&self, id: u32) -> &str {
        &self.words[id as usize]
    }
}

pub fn is_han(c: char) -> bool {
    matches!(c, '\u{4e00}'..='\u{9fff}' | '\u{3400}'..='\u{4dbf}' | '\u{f900}'..='\u{faff}')
}

pub fn runs(line: &str) -> impl Iterator<Item = Vec<char>> + '_ {
    line.split(|c: char| !is_han(c))
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().collect())
}

fn pair(a: u32, b: u32) -> u64 {
    (u64::from(a) << ID_BITS) | u64::from(b)
}

#[derive(Default)]
pub struct Counts {
    pub unigrams: Vec<u64>,
    pub bigrams: FxHashMap<u64, u32>,
}

pub fn count(vocab: &Vocab, input: impl BufRead) -> io::Result<Counts> {
    let mut c = Counts {
        unigrams: vec![0; vocab.words.len()],
        bigrams: FxHashMap::default(),
    };
    let mut ids = Vec::new();
    for line in input.lines() {
        let line = line?;
        for run in runs(&line) {
            ids.clear();
            ids.push(1);
            vocab.segment(&run, &mut ids);
            ids.push(1);
            for w in ids.windows(2) {
                if w[0] != 0 && w[1] != 0 {
                    *c.bigrams.entry(pair(w[0], w[1])).or_default() += 1;
                }
            }
            for &id in &ids[1..] {
                c.unigrams[id as usize] += 1;
            }
        }
    }
    Ok(c)
}

fn discount(counts: &FxHashMap<u64, u32>) -> f64 {
    let (mut n1, mut n2) = (0u64, 0u64);
    for &c in counts.values() {
        match c {
            1 => n1 += 1,
            2 => n2 += 1,
            _ => {}
        }
    }
    if n1 + n2 == 0 {
        return 0.75;
    }
    (n1 as f64 / (n1 + 2 * n2) as f64).clamp(0.1, 0.9)
}

pub struct Model {
    pub unigrams: Vec<(u32, f64, u64)>,
    pub bigrams: Vec<(u32, u32, f64, u32)>,
    pub discount: f64,
}

pub fn estimate(vocab: &Vocab, c: &Counts) -> Model {
    let total = c.unigrams.iter().sum::<u64>() as f64;
    let p1 = |w: u32| c.unigrams[w as usize].max(1) as f64 / total;
    let d = discount(&c.bigrams);
    let mut fan = vec![0u32; c.unigrams.len()];
    let mut hist = vec![0u64; c.unigrams.len()];
    for (&k, &n) in &c.bigrams {
        let a = (k >> ID_BITS) as usize;
        fan[a] += 1;
        hist[a] += u64::from(n);
    }
    let unigrams = c
        .unigrams
        .iter()
        .enumerate()
        .skip(2)
        .filter(|&(_, &n)| n > 0)
        .map(|(w, &n)| {
            let w = w as u32;
            (w, p1(w).ln() + f64::from(vocab.costs[w as usize]), n)
        })
        .collect();
    let mask = (1u64 << ID_BITS) - 1;
    let bigrams = c
        .bigrams
        .iter()
        .map(|(&k, &n)| {
            let (a, b) = ((k >> ID_BITS) as u32, (k & mask) as u32);
            let h = hist[a as usize] as f64;
            let p2 = (f64::from(n) - d).max(0.0) / h + d * f64::from(fan[a as usize]) / h * p1(b);
            (a, b, (p2 / p1(b)).ln(), n)
        })
        .collect();
    Model {
        unigrams,
        bigrams,
        discount: d,
    }
}

pub fn write_tables(
    vocab: &Vocab,
    model: &mut Model,
    opts: &NgramOpts,
) -> io::Result<(usize, usize)> {
    let dir = Path::new(&opts.out);
    std::fs::create_dir_all(dir)?;
    let (u, cap) = (opts.unigram_weight, opts.unigram_cap);
    let mut out = BufWriter::new(std::fs::File::create(dir.join("unigram.tsv"))?);
    writeln!(
        out,
        "# 語料詞頻修正（ime-cli ngram，w={u}，cap={cap}，min_count={}）：詞<TAB>加分(ln)",
        opts.min_count
    )?;
    let mut nu = 0;
    for &(w, bonus, n) in &model.unigrams {
        let v = (u * bonus).clamp(-cap, cap);
        if n >= u64::from(opts.min_count) && v.abs() >= UNIGRAM_MIN_BONUS {
            writeln!(out, "{}\t{v:.3}", vocab.word(w))?;
            nu += 1;
        }
    }
    out.flush()?;

    let w = opts.weight;
    model.bigrams.sort_unstable_by_key(|r| (r.0, r.1));
    let mut out = BufWriter::new(std::fs::File::create(dir.join("bigram.tsv"))?);
    writeln!(
        out,
        "# 語料詞 bigram 加分（ime-cli ngram，w={w}，min_count={}，D={:.3}，{BOUNDARY} 為句首／句尾）：前詞<TAB>後詞<TAB>加分(ln)",
        opts.min_count, model.discount
    )?;
    let mut nb = 0;
    for &(a, b, bonus, n) in &model.bigrams {
        if n >= opts.min_count && (w * bonus).abs() >= opts.min_bonus {
            writeln!(
                out,
                "{}\t{}\t{:.3}",
                vocab.word(a),
                vocab.word(b),
                w * bonus
            )?;
            nb += 1;
        }
    }
    out.flush()?;
    Ok((nu, nb))
}

pub fn ngram(lexicon: &str, opts: NgramOpts) -> Result<(), Box<dyn std::error::Error>> {
    let vocab = Vocab::from_tsv(lexicon)?;
    eprintln!(
        "詞庫 {} 個詞，最長 {} 字",
        vocab.words.len() - 2,
        vocab.max_chars
    );
    let counts = count(&vocab, io::stdin().lock())?;
    eprintln!(
        "{} 個詞次，{} 組 bigram",
        counts.unigrams.iter().sum::<u64>(),
        counts.bigrams.len()
    );
    let mut model = estimate(&vocab, &counts);
    drop(counts);
    let (nu, nb) = write_tables(&vocab, &mut model, &opts)?;
    eprintln!("已寫入 {}：詞頻修正 {nu} 筆、bigram {nb} 組", opts.out);
    Ok(())
}
