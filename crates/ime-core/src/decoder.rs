use crate::lexicon::{Entry, Lexicon, bigram_after};
use crate::segment::{Span, SpanKind};
use crate::syllable::Syllable;

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};
use std::ops::Range;

const EPS: f32 = 1e-6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegKind {
    Zh,
    En,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub raw: Range<usize>,
    pub kind: SegKind,
    pub syllables: Vec<Syllable>,
    pub alternatives: Vec<String>,
    pub pending: bool,
    pub locked: bool,
    pub auto_corrected: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DecodeConfig {
    pub unknown_syllable_cost: f32,
    pub max_alternatives: usize,
    pub segment_penalty: f32,
}

impl Default for DecodeConfig {
    fn default() -> Self {
        DecodeConfig {
            unknown_syllable_cost: 30.0,
            max_alternatives: 9,
            segment_penalty: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lock {
    pub raw: Range<usize>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub text: String,
    pub raw: Range<usize>,
    pub syllables: usize,
    pub cost: f32,
}

pub fn decode(spans: &[Span], lex: &dyn Lexicon) -> Vec<Segment> {
    Decoder::default().decode(spans, lex, &[])
}

pub fn decode_with(spans: &[Span], lex: &dyn Lexicon, cfg: &DecodeConfig) -> Vec<Segment> {
    Decoder::new(cfg.clone()).decode(spans, lex, &[])
}

#[derive(Debug, Default)]
pub struct Decoder {
    cfg: DecodeConfig,
    runs: Vec<RunCache>,
    lead: String,
}

impl Decoder {
    pub fn new(cfg: DecodeConfig) -> Self {
        Decoder {
            cfg,
            runs: Vec::new(),
            lead: String::new(),
        }
    }

    pub fn set_lead(&mut self, lead: &str) {
        self.lead = lead.to_owned();
    }

    pub fn config(&self) -> &DecodeConfig {
        &self.cfg
    }

    pub fn set_config(&mut self, cfg: DecodeConfig) {
        if cfg != self.cfg {
            self.cfg = cfg;
            self.invalidate();
        }
    }

    pub fn invalidate(&mut self) {
        self.runs.clear();
    }

    pub fn decode(&mut self, spans: &[Span], lex: &dyn Lexicon, locks: &[Lock]) -> Vec<Segment> {
        let mut out = Vec::new();
        let mut run_idx = 0;
        for (gi, group) in spans.chunk_by(|a, b| is_zh(a) == is_zh(b)).enumerate() {
            if !is_zh(&group[0]) {
                out.extend(group.iter().filter_map(english_segment));
                continue;
            }
            if self.runs.len() == run_idx {
                self.runs.push(RunCache::default());
            }
            let lead = if gi == 0 { self.lead.as_str() } else { "" };
            out.extend(self.runs[run_idx].decode(group, lex, &self.cfg, locks, lead));
            run_idx += 1;
        }
        self.runs.truncate(run_idx);
        out
    }

    pub fn candidates_at(
        &self,
        spans: &[Span],
        lex: &dyn Lexicon,
        raw_pos: usize,
    ) -> Vec<Candidate> {
        let Some(i) = spans.iter().position(|s| s.start == raw_pos && is_zh(s)) else {
            return Vec::new();
        };
        let syls: Vec<Syllable> = spans[i..].iter().map_while(zh_syllable).collect();
        let max_len = lex.max_word_len().min(syls.len());

        let mut out: Vec<Candidate> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for len in (1..=max_len).rev() {
            let seg = &syls[..len];
            if !lex.has_prefix(seg) {
                continue;
            }
            let raw = spans[i].start..spans[i + len - 1].end;
            for e in lex.lookup(seg) {
                if seen.insert(e.text.clone()) {
                    out.push(Candidate {
                        text: e.text,
                        raw: raw.clone(),
                        syllables: len,
                        cost: e.cost,
                    });
                }
            }
        }

        if out.is_empty() && self.cfg.max_alternatives > 0 {
            out.push(Candidate {
                text: syls[0].to_string(),
                raw: spans[i].start..spans[i].end,
                syllables: 1,
                cost: self.cfg.unknown_syllable_cost,
            });
        }
        out
    }

    pub fn candidates_ending_at(
        &self,
        spans: &[Span],
        lex: &dyn Lexicon,
        raw_end: usize,
    ) -> Vec<Candidate> {
        let Some(j) = spans.iter().position(|s| s.end == raw_end && is_zh(s)) else {
            return Vec::new();
        };
        let first = spans[..j]
            .iter()
            .rposition(|s| !is_zh(s))
            .map_or(0, |p| p + 1);
        let syls: Vec<Syllable> = spans[first..=j].iter().filter_map(zh_syllable).collect();
        let m = syls.len();
        let max_len = lex.max_word_len().min(m);

        let mut out: Vec<Candidate> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for len in (1..=max_len).rev() {
            let raw = spans[j + 1 - len].start..spans[j].end;
            for e in lex.lookup(&syls[m - len..]) {
                if seen.insert(e.text.clone()) {
                    out.push(Candidate {
                        text: e.text,
                        raw: raw.clone(),
                        syllables: len,
                        cost: e.cost,
                    });
                }
            }
        }

        if out.is_empty() && self.cfg.max_alternatives > 0 {
            out.push(Candidate {
                text: syls[m - 1].to_string(),
                raw: spans[j].start..spans[j].end,
                syllables: 1,
                cost: self.cfg.unknown_syllable_cost,
            });
        }
        out
    }

    pub fn nbest(
        &self,
        spans: &[Span],
        lex: &dyn Lexicon,
        locks: &[Lock],
        k: usize,
    ) -> Vec<Vec<Segment>> {
        self.nbest_scored(spans, lex, locks, k)
            .into_iter()
            .map(|(_, sent)| sent)
            .collect()
    }

    pub fn nbest_scored(
        &self,
        spans: &[Span],
        lex: &dyn Lexicon,
        locks: &[Lock],
        k: usize,
    ) -> Vec<(f32, Vec<Segment>)> {
        if k == 0 {
            return Vec::new();
        }
        let mut parts: Vec<Vec<Path>> = Vec::new();
        for group in spans.chunk_by(|a, b| is_zh(a) == is_zh(b)) {
            if is_zh(&group[0]) {
                parts.push(run_nbest(group, lex, &self.cfg, locks, k));
            } else {
                parts.push(vec![Path {
                    cost: 0.0,
                    segments: group.iter().filter_map(english_segment).collect(),
                }]);
            }
        }
        combine(&parts, k)
    }
}

#[derive(Debug, Clone, Copy)]
struct Step {
    cost: f32,
    count: usize,
    prev: usize,
}

#[derive(Debug, Clone)]
struct Pick {
    text: String,
    alts: Vec<String>,
    locked: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct RunLock {
    start: usize,
    end: usize,
    text: String,
}

#[derive(Debug, Default)]
struct RunCache {
    syls: Vec<Syllable>,
    lead: String,
    locks: Vec<RunLock>,
    max_len: usize,
    steps: Vec<Option<Step>>,
    picks: Vec<Option<Pick>>,
}

impl RunCache {
    fn decode(
        &mut self,
        run: &[Span],
        lex: &dyn Lexicon,
        cfg: &DecodeConfig,
        locks: &[Lock],
        lead: &str,
    ) -> Vec<Segment> {
        let items: Vec<(Syllable, usize, usize)> = run
            .iter()
            .filter_map(|s| zh_syllable(s).map(|y| (y, s.start, s.end)))
            .collect();
        let syls: Vec<Syllable> = items.iter().map(|x| x.0).collect();
        let n = syls.len();
        let max_len = lex.max_word_len();
        let run_locks = map_locks(&items, locks);

        let p = if self.max_len == max_len && self.locks == run_locks && self.lead == lead {
            self.syls
                .iter()
                .zip(&syls)
                .take_while(|(a, b)| a == b)
                .count()
        } else {
            0
        };

        self.steps.truncate(p + 1);
        self.steps.resize(n + 1, None);
        self.picks.truncate(p + 1);
        self.picks.resize_with(n + 1, || None);
        self.steps[0] = Some(Step {
            cost: 0.0,
            count: 0,
            prev: 0,
        });

        let mut lock_at: Vec<Option<usize>> = vec![None; n];
        for (li, l) in run_locks.iter().enumerate() {
            lock_at[l.start] = Some(li);
        }
        let mut next_lock = vec![n; n + 1];
        for k in (0..n).rev() {
            next_lock[k] = if k + 1 < n && lock_at[k + 1].is_some() {
                k + 1
            } else {
                next_lock[k + 1]
            };
        }

        let lo = run_locks
            .iter()
            .filter(|l| l.end > p)
            .map(|l| l.start)
            .fold(p.saturating_sub(max_len.saturating_sub(1)), usize::min);

        for k in lo..n {
            let Some(base) = self.steps[k] else {
                continue;
            };

            if let Some(li) = lock_at[k] {
                let l = &run_locks[li];
                if l.end > p {
                    self.relax(base, k, l.end, cfg.segment_penalty, || Pick {
                        text: l.text.clone(),
                        alts: if cfg.max_alternatives > 0 {
                            vec![l.text.clone()]
                        } else {
                            Vec::new()
                        },
                        locked: true,
                    });
                }
                continue;
            }

            let prev = self.picks[k].as_ref().map(|p| p.text.clone());
            for end in (k + 1)..=(k + max_len).min(next_lock[k]) {
                if end <= p {
                    continue;
                }
                if joins_pending(&syls, k, end) {
                    break;
                }
                let seg = &syls[k..end];
                let prefix = lex.has_prefix(seg);
                let mut entries = if prefix { lex.lookup(seg) } else { Vec::new() };
                match &prev {
                    Some(prev) => apply_bigrams(&mut entries, |t| lex.bigram(prev, t)),
                    None if !lead.is_empty() => {
                        apply_bigrams(&mut entries, |t| bigram_after(lex, lead, t));
                    }
                    None => {}
                }
                let cost = match entries.first() {
                    Some(e) => Some(e.cost),
                    None if seg.len() == 1 => Some(cfg.unknown_syllable_cost),
                    None => None,
                };
                if let Some(cost) = cost {
                    self.relax(base, k, end, cost + cfg.segment_penalty, || {
                        make_pick(entries, seg, cfg.max_alternatives)
                    });
                }
                if !prefix {
                    break;
                }
            }
        }

        let mut words = Vec::new();
        let mut pos = n;
        while pos > 0 {
            let (Some(step), Some(pick)) = (self.steps[pos], self.picks[pos].as_ref()) else {
                debug_assert!(false, "位置 {pos} 不可達");
                break;
            };
            let start = step.prev;
            words.push(Segment {
                text: pick.text.clone(),
                raw: items[start].1..items[pos - 1].2,
                kind: SegKind::Zh,
                syllables: syls[start..pos].to_vec(),
                alternatives: pick.alts.clone(),
                pending: syls[pos - 1].is_pending(),
                locked: pick.locked,
                auto_corrected: false,
            });
            pos = start;
        }
        words.reverse();

        self.syls = syls;
        self.lead = lead.to_owned();
        self.locks = run_locks;
        self.max_len = max_len;
        words
    }

    fn relax(
        &mut self,
        base: Step,
        from: usize,
        end: usize,
        cost: f32,
        pick: impl FnOnce() -> Pick,
    ) {
        let cand = Step {
            cost: base.cost + cost,
            count: base.count + 1,
            prev: from,
        };
        if is_better(&cand, self.steps[end].as_ref()) {
            self.steps[end] = Some(cand);
            self.picks[end] = Some(pick());
        }
    }
}

fn is_better(cand: &Step, cur: Option<&Step>) -> bool {
    match cur {
        None => true,
        Some(b) => {
            cand.cost < b.cost - EPS || ((cand.cost - b.cost).abs() <= EPS && cand.count < b.count)
        }
    }
}

fn apply_bigrams(entries: &mut [Entry], bonus: impl Fn(&str) -> f32) {
    let mut changed = false;
    for e in entries.iter_mut() {
        let b = bonus(&e.text);
        if b != 0.0 {
            e.cost -= b;
            changed = true;
        }
    }
    if changed {
        entries.sort_by(|a, b| a.cost.total_cmp(&b.cost).then_with(|| a.text.cmp(&b.text)));
    }
}

fn make_pick(entries: Vec<Entry>, seg: &[Syllable], max_alts: usize) -> Pick {
    let mut it = entries.into_iter();
    let Some(top) = it.next() else {
        let text: String = seg.iter().map(Syllable::to_string).collect();
        let alts = if max_alts > 0 {
            vec![text.clone()]
        } else {
            Vec::new()
        };
        return Pick {
            text,
            alts,
            locked: false,
        };
    };
    let mut alts = Vec::new();
    if max_alts > 0 {
        alts.push(top.text.clone());
        alts.extend(it.take(max_alts - 1).map(|e| e.text));
    }
    Pick {
        text: top.text,
        alts,
        locked: false,
    }
}

/// A syllable still being typed must not form a word with the finished syllables before it.
/// Otherwise words that merely start with the right sounds take over the finished text while the
/// user types: after 並 the half-typed ㄏ matches 病號, so 並 flickers to 病 (and 試試 + ㄐㄧ to
/// 是世紀). The finished text stays as decoded until the syllable is complete.
fn joins_pending(syls: &[Syllable], from: usize, end: usize) -> bool {
    end - from > 1 && syls[end - 1].is_pending()
}

fn map_locks(items: &[(Syllable, usize, usize)], locks: &[Lock]) -> Vec<RunLock> {
    let mut mapped: Vec<RunLock> = locks
        .iter()
        .filter_map(|l| {
            let start = items.iter().position(|it| it.1 == l.raw.start)?;
            let last = items.iter().position(|it| it.2 == l.raw.end)?;
            (start <= last).then(|| RunLock {
                start,
                end: last + 1,
                text: l.text.clone(),
            })
        })
        .collect();
    mapped.sort_by_key(|l| l.start);

    let mut kept: Vec<RunLock> = Vec::with_capacity(mapped.len());
    for l in mapped {
        if kept.last().is_none_or(|prev| l.start >= prev.end) {
            kept.push(l);
        }
    }
    kept
}

struct Path {
    cost: f32,
    segments: Vec<Segment>,
}

struct Edge {
    from: usize,
    text: String,
    cost: f32,
    locked: bool,
}

struct Ranked<T> {
    cost: f32,
    count: usize,
    item: T,
}

impl<T> PartialEq for Ranked<T> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl<T> Eq for Ranked<T> {}

impl<T> PartialOrd for Ranked<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for Ranked<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.count.cmp(&self.count))
    }
}

const NBEST_POP_FACTOR: usize = 64;

fn run_nbest(
    run: &[Span],
    lex: &dyn Lexicon,
    cfg: &DecodeConfig,
    locks: &[Lock],
    k: usize,
) -> Vec<Path> {
    let items: Vec<(Syllable, usize, usize)> = run
        .iter()
        .filter_map(|s| zh_syllable(s).map(|y| (y, s.start, s.end)))
        .collect();
    let syls: Vec<Syllable> = items.iter().map(|x| x.0).collect();
    let n = syls.len();
    let max_len = lex.max_word_len().max(1);
    let run_locks = map_locks(&items, locks);

    let mut covered = vec![false; n];
    let mut lock_ending = vec![None; n + 1];
    for (li, l) in run_locks.iter().enumerate() {
        covered[l.start..l.end].fill(true);
        lock_ending[l.end] = Some(li);
    }

    let per_span = cfg.max_alternatives.max(1);
    let mut edges: Vec<Vec<Edge>> = (0..=n).map(|_| Vec::new()).collect();
    for end in 1..=n {
        if let Some(li) = lock_ending[end] {
            let l = &run_locks[li];
            edges[end].push(Edge {
                from: l.start,
                text: l.text.clone(),
                cost: cfg.segment_penalty,
                locked: true,
            });
            continue;
        }
        for len in 1..=max_len.min(end) {
            let from = end - len;
            if covered[from] {
                break;
            }
            if joins_pending(&syls, from, end) {
                break;
            }
            let seg = &syls[from..end];
            let entries = lex.lookup(seg);
            if entries.is_empty() && len == 1 {
                edges[end].push(Edge {
                    from,
                    text: seg[0].to_string(),
                    cost: cfg.unknown_syllable_cost + cfg.segment_penalty,
                    locked: false,
                });
            }
            for e in entries.into_iter().take(per_span) {
                edges[end].push(Edge {
                    from,
                    text: e.text,
                    cost: e.cost + cfg.segment_penalty,
                    locked: false,
                });
            }
        }
    }

    let mut best: Vec<Option<f32>> = vec![None; n + 1];
    best[0] = Some(0.0);
    for end in 1..=n {
        best[end] = edges[end]
            .iter()
            .filter_map(|e| Some(best[e.from]? + e.cost))
            .min_by(f32::total_cmp);
    }

    let mut arena: Vec<(usize, usize, usize)> = Vec::new();
    let mut heap = BinaryHeap::new();
    heap.push(Ranked {
        cost: best[n].unwrap_or(0.0),
        count: 0,
        item: (n, 0.0f32, usize::MAX),
    });
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    let mut pops = 0;

    while let Some(Ranked { count, item, .. }) = heap.pop() {
        let (pos, g, node) = item;
        pops += 1;
        if pops > k * NBEST_POP_FACTOR {
            break;
        }
        if pos > 0 {
            for (ei, e) in edges[pos].iter().enumerate() {
                let Some(h) = best[e.from] else { continue };
                arena.push((node, pos, ei));
                heap.push(Ranked {
                    cost: g + e.cost + h,
                    count: count + 1,
                    item: (e.from, g + e.cost, arena.len() - 1),
                });
            }
            continue;
        }

        let mut segments = Vec::new();
        let mut cur = node;
        while cur != usize::MAX {
            let (parent, end, ei) = arena[cur];
            let e = &edges[end][ei];
            segments.push(Segment {
                text: e.text.clone(),
                raw: items[e.from].1..items[end - 1].2,
                kind: SegKind::Zh,
                syllables: syls[e.from..end].to_vec(),
                alternatives: Vec::new(),
                pending: syls[end - 1].is_pending(),
                locked: e.locked,
                auto_corrected: false,
            });
            cur = parent;
        }
        let text: String = segments.iter().map(|g| g.text.as_str()).collect();
        if seen.insert(text) {
            out.push(Path { cost: g, segments });
            if out.len() == k {
                break;
            }
        }
    }
    out
}

fn combine(parts: &[Vec<Path>], k: usize) -> Vec<(f32, Vec<Segment>)> {
    if parts.iter().any(Vec::is_empty) {
        return Vec::new();
    }
    let total = |idx: &[usize]| -> (f32, usize) {
        parts.iter().zip(idx).fold((0.0, 0), |(c, n), (p, &i)| {
            (c + p[i].cost, n + p[i].segments.len())
        })
    };
    let start = vec![0; parts.len()];
    let (cost, count) = total(&start);
    let mut heap = BinaryHeap::from([Ranked {
        cost,
        count,
        item: start.clone(),
    }]);
    let mut seen: HashSet<Vec<usize>> = HashSet::from([start]);
    let mut out = Vec::new();

    while let Some(Ranked {
        item: idx, cost, ..
    }) = heap.pop()
    {
        out.push((
            cost,
            parts
                .iter()
                .zip(&idx)
                .flat_map(|(p, &i)| p[i].segments.iter().cloned())
                .collect(),
        ));
        if out.len() == k {
            break;
        }
        for r in 0..parts.len() {
            if idx[r] + 1 < parts[r].len() {
                let mut next = idx.clone();
                next[r] += 1;
                if seen.insert(next.clone()) {
                    let (cost, count) = total(&next);
                    heap.push(Ranked {
                        cost,
                        count,
                        item: next,
                    });
                }
            }
        }
    }
    out
}

fn is_zh(s: &Span) -> bool {
    matches!(s.kind, SpanKind::Zhuyin(_))
}

fn zh_syllable(s: &Span) -> Option<Syllable> {
    match s.kind {
        SpanKind::Zhuyin(y) => Some(y),
        SpanKind::English(_) => None,
    }
}

fn english_segment(s: &Span) -> Option<Segment> {
    match &s.kind {
        SpanKind::English(w) => Some(Segment {
            text: w.clone(),
            raw: s.start..s.end,
            kind: SegKind::En,
            syllables: Vec::new(),
            alternatives: Vec::new(),
            pending: false,
            locked: false,
            auto_corrected: false,
        }),
        SpanKind::Zhuyin(_) => None,
    }
}

#[cfg(test)]
mod tests;
