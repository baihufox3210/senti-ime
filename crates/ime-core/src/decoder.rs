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
mod tests {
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
}
